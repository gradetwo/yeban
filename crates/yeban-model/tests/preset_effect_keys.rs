//! 门禁：预制混响 / 卷积段的键集合必须落在**引擎认的参数名**内，旧键与未知键
//! 一律响亮拒绝。
//!
//! 引擎的规范名（唯一真相源）：
//! - 混响：`crates/yeban-engine/src/insert.rs` §8.1 —— `reverb_size` / `reverb_damp` /
//!   `reverb_wet`（`reverb_wet_mix` 是别名）/ `reverb_predelay_s`。⛔ 不认
//!   `reverb_mix`、`reverb_width`。
//! - 卷积：同文件 §9.3 —— `conv_predelay_s` / `conv_dry` / `conv_wet` /
//!   `conv_ir_gain_db` / `conv_ir_decay_s` / `conv_ir_seed`。

use std::path::Path;

use yeban_model::preset::effect_param_pairs;
use yeban_model::preset::{Preset, PresetConvolution, PresetError, PresetReverb};

/// 引擎认下的混响参数名（含文档列出的别名）。
const ENGINE_REVERB_PARAMS: [&str; 5] = [
    "reverb_size",
    "reverb_damp",
    "reverb_wet",
    "reverb_wet_mix",
    "reverb_predelay_s",
];

/// 引擎认下的卷积参数名（含文档列出的别名）。
const ENGINE_CONV_PARAMS: [&str; 9] = [
    "conv_predelay_s",
    "conv_pre_delay_s",
    "conv_predelay",
    "conv_dry",
    "conv_wet",
    "conv_wet_mix",
    "conv_ir_gain_db",
    "conv_ir_gain",
    "conv_ir_decay_s",
];

fn minimal_preset(effects: serde_json::Value) -> serde_json::Value {
    let mut preset = serde_json::json!({
        "format": 1,
        "id": "user:01J8ZQ00000000000000000001",
        "name": "Gate Fixture",
        "instrument": "salamander-grand",
        "instrument_sfz": "assets/samples/salamander-grand/Salamander Grand Piano V3.sfz",
        "scope": "instrument",
        "strip": {"input_gain_db": 0.0},
    });
    if let Some(object) = preset.as_object_mut() {
        for (key, value) in effects.as_object().expect("效果段必须是对象") {
            object.insert(key.clone(), value.clone());
        }
    }
    preset
}

fn parse_error(preset: serde_json::Value) -> String {
    let bytes = serde_json::to_vec(&preset).expect("序列化夹具");
    match Preset::parse(&bytes) {
        Ok(_) => panic!("这份预制必须被拒绝：{preset}"),
        Err(PresetError::InvalidJson { detail }) => detail,
        Err(other) => panic!("期望 InvalidJson，实际 {other:?}"),
    }
}

/// ① 六件工厂预制逐一解析，产出的参数名必须全在引擎白名单内。
#[test]
fn factory_preset_effect_keys_are_a_subset_of_engine_params() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/presets");
    let mut checked = 0_usize;
    for entry in std::fs::read_dir(&dir).expect("读工厂预制目录") {
        let path = entry.expect("目录项").path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let bytes = std::fs::read(&path).expect("读预制");
        let preset = Preset::parse(&bytes).unwrap_or_else(|error| {
            panic!("工厂预制 {} 必须能解析：{error}", path.display());
        });
        let raw: serde_json::Value = serde_json::from_slice(&bytes).expect("合法 JSON");
        for (section, pairs, allowed) in [
            (
                "reverb",
                preset.reverb.as_ref().map(PresetReverb::param_pairs),
                ENGINE_REVERB_PARAMS.as_slice(),
            ),
            (
                "convolution",
                preset
                    .convolution
                    .as_ref()
                    .map(PresetConvolution::param_pairs),
                ENGINE_CONV_PARAMS.as_slice(),
            ),
        ] {
            if raw.get(section).is_none() {
                assert!(
                    pairs.is_none(),
                    "{} 有 `{section}` 段却没解析成结构体",
                    path.display()
                );
                continue;
            }
            let pairs = pairs.unwrap_or_else(|| panic!("{} 缺 `{section}` 结构体", path.display()));
            assert!(
                !pairs.is_empty(),
                "{} 的 `{section}` 段不得为空",
                path.display()
            );
            for (name, value) in pairs {
                assert!(
                    allowed.contains(&name.as_str()),
                    "{} 的 `{section}` 段产出了引擎不认的参数名 `{name}`",
                    path.display()
                );
                assert!(value.is_finite(), "参数 `{name}` 必须是有限值");
            }
        }
        // 旧键不许以任何形式残留在源文件里（`mix`/`width` 是混响的地雷）。
        if let Some(reverb) = raw.get("reverb") {
            for legacy in ["mix", "width", "predelay"] {
                assert!(
                    reverb.get(legacy).is_none(),
                    "{} 的 reverb 段仍带旧键 `{legacy}`",
                    path.display()
                );
            }
        }
        if let Some(convolution) = raw.get("convolution") {
            assert!(
                convolution.get("pre_delay_s").is_none(),
                "{} 的 convolution 段仍带旧键 `pre_delay_s`",
                path.display()
            );
            let keys = convolution.as_object().expect("卷积段必须是对象");
            assert_eq!(
                keys.len(),
                4,
                "{} 的 convolution 段应有 4 个 conv_* 键，空集合上的 .all() 恒真不算证据",
                path.display()
            );
            assert!(
                keys.keys().all(|key| key.starts_with("conv_")),
                "{} 的 convolution 键必须全是 conv_* 规范名：{keys:?}",
                path.display()
            );
        }
        if let Some(reverb) = raw.get("reverb") {
            let keys = reverb.as_object().expect("混响段必须是对象");
            assert_eq!(
                keys.len(),
                4,
                "{} 的 reverb 段应有 4 个 reverb_* 键，空集合上的 .all() 恒真不算证据",
                path.display()
            );
            assert!(
                keys.keys().all(|key| key.starts_with("reverb_")),
                "{} 的 reverb 键必须全是 reverb_* 规范名：{keys:?}",
                path.display()
            );
        }
        checked += 1;
    }
    assert_eq!(checked, 6, "工厂预制应为 6 件，实际 {checked}");
}

/// ② 结构体投影出的名字是引擎规范名（不是 `reverb_mix` / `conv_pre_delay_s`）。
#[test]
fn typed_sections_project_engine_canonical_names() {
    let reverb = PresetReverb {
        reverb_size: 0.45,
        reverb_damp: 0.35,
        reverb_wet: 0.25,
        reverb_predelay_s: 0.012,
    };
    let names: Vec<String> = reverb
        .param_pairs()
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(
        names,
        vec![
            "reverb_size".to_owned(),
            "reverb_damp".to_owned(),
            "reverb_wet".to_owned(),
            "reverb_predelay_s".to_owned(),
        ]
    );
    assert_eq!(
        names.len(),
        4,
        "混响投影应产出 4 个规范名，空集合上的 .any() 恒假不算证据"
    );
    // 与 `!names.iter().any(|name| name == "reverb_mix")` 等价；写成 `.all()` 是因为
    // model 守卫的根解析不剥前导 `!`（`!names` 永远匹配不到下界），改写后已有的
    // `names.len() == 4` 才能被认作本断言的非空证据。
    assert!(
        names.iter().all(|name| name != "reverb_mix"),
        "湿声旋钮必须叫 `reverb_wet`"
    );

    let convolution = PresetConvolution {
        conv_predelay_s: 0.0,
        conv_dry: 1.0,
        conv_wet: 0.25,
        conv_ir_gain_db: 0.0,
        conv_ir_decay_s: Some(1.2),
    };
    let names: Vec<String> = convolution
        .param_pairs()
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(
        names,
        vec![
            "conv_predelay_s".to_owned(),
            "conv_dry".to_owned(),
            "conv_wet".to_owned(),
            "conv_ir_gain_db".to_owned(),
            "conv_ir_decay_s".to_owned(),
        ]
    );
    // 通用投影（旧路径）在同一批键上会产出这些**引擎不认**的名字 —— 留作对照。
    let old_style = effect_param_pairs(
        "reverb",
        &serde_json::json!({"mix": 0.25, "width": 0.8, "predelay": 0.012}),
    );
    let old_names: Vec<&str> = old_style.iter().map(|(name, _)| name.as_str()).collect();
    assert!(
        old_names.contains(&"reverb_mix") && old_names.contains(&"reverb_width"),
        "旧投影必须暴露 `reverb_mix` / `reverb_width`：{old_names:?}"
    );
    assert_eq!(
        old_names.len(),
        3,
        "旧投影应产出 3 个旧名（mix/width/predelay），空集合上的 .all() 恒真不算证据"
    );
    assert!(
        old_names
            .iter()
            .all(|name| !ENGINE_REVERB_PARAMS.contains(name)),
        "旧投影的名字应当**全部**落在引擎白名单外：{old_names:?}"
    );
}

/// ③ 旧混响键（`mix` / `width` / `predelay`）→ 解析即红，错误点名未知字段。
#[test]
fn legacy_reverb_keys_are_rejected_loudly() {
    for legacy in ["mix", "width", "predelay"] {
        let mut reverb = serde_json::json!({
            "reverb_size": 0.45, "reverb_damp": 0.35, "reverb_wet": 0.25,
            "reverb_predelay_s": 0.012
        });
        reverb
            .as_object_mut()
            .expect("混响对象")
            .insert(legacy.to_owned(), serde_json::json!(0.25));
        let detail = parse_error(minimal_preset(serde_json::json!({"reverb": reverb})));
        assert!(
            detail.contains("unknown field") && detail.contains(legacy),
            "旧键 `{legacy}` 必须被点名拒绝：{detail}"
        );
    }
}

/// ④ 旧卷积键 `pre_delay_s` / `ir_gain_db` 之外的拼法与未知键 → 解析即红。
#[test]
fn legacy_convolution_key_is_rejected_loudly() {
    let detail = parse_error(minimal_preset(serde_json::json!({
        "convolution": {"pre_delay_s": 0.0, "conv_dry": 1.0, "conv_wet": 0.25, "conv_ir_gain_db": 0.0}
    })));
    assert!(
        detail.contains("unknown field") && detail.contains("pre_delay_s"),
        "预制必须写规范名 `predelay_s`；错误：{detail}"
    );
}

/// ⑤ 发送的 effect 只认 `freeverb` / `convolution`；拼错名字即红。
#[test]
fn unknown_send_effect_is_rejected_loudly() {
    let detail = parse_error(minimal_preset(serde_json::json!({
        "sends": [{"aux": "Room", "gain_db": -14.0, "effect": "spring"}]
    })));
    assert!(
        detail.contains("unknown variant") && detail.contains("spring"),
        "错误必须点名未知变体：{detail}"
    );
}

/// ⑥ 另存路径的反向收段：旧设备键 `reverb_mix` / `reverb_width` 响亮拒绝。
#[test]
fn reverse_capture_rejects_engine_unknown_keys() {
    let params: serde_json::Map<String, serde_json::Value> =
        serde_json::from_value(serde_json::json!({
            "reverb_size": 0.45,
            "reverb_damp": 0.35,
            "reverb_mix": 0.25,
            "reverb_width": 0.8,
            "reverb_predelay": 0.012,
        }))
        .expect("对象");
    let error = PresetReverb::from_engine_params(&params).expect_err("旧键必须拒绝");
    assert!(
        error.contains("reverb_mix") && error.contains("reverb_size"),
        "错误须点名坏键并给出白名单：{error}"
    );

    let params: serde_json::Map<String, serde_json::Value> =
        serde_json::from_value(serde_json::json!({
            "conv_predelay_s": 0.0,
            "conv_dry": 1.0,
            "conv_wet": 0.25,
            "conv_ir_gain_db": 0.0,
            "conv_irdata": 1.0,
        }))
        .expect("对象");
    let error = PresetConvolution::from_engine_params(&params).expect_err("未知键必须拒绝");
    assert!(error.contains("conv_irdata"), "错误须点名坏键：{error}");
}
