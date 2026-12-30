//! T-69 / ISS-MY81W0Y4-6B0B42: `tools/list` 顶层参数必须广播 JSON Schema
//! `default`，缺省不再只能读散文。只钉可核实的常数缺省；随工程/流派/环境
//! 移动或缺席即无语义的参数不写假常数。

use serde_json::{Value, json};

fn default_of(tool: &str, param: &str) -> Value {
    let catalog = yeban_mcp::tools::catalog();
    let tools = catalog["tools"].as_array().expect("tools array");
    let entry = tools
        .iter()
        .find(|entry| entry["name"] == tool)
        .unwrap_or_else(|| panic!("tool {tool} missing"));
    entry["inputSchema"]["properties"][param]["default"].clone()
}

#[test]
fn issue_named_defaults_are_broadcast() {
    // ISS 点名的四处：query limit/fields、normalize、saveFirst。
    assert_eq!(default_of("yeban_query_project", "limit"), json!(100));
    assert_eq!(default_of("yeban_query_project", "fields"), json!([]));
    assert_eq!(default_of("yeban_render_master", "normalize"), json!(false));
    assert_eq!(default_of("yeban_close_project", "saveFirst"), json!(true));
}

#[test]
fn constant_defaults_match_handler_values() {
    // 每类形态抽样（值均已对照 handler 解析点核实）。
    assert_eq!(default_of("yeban_query_project", "dryRun"), json!(false));
    assert_eq!(default_of("yeban_query_project", "offset"), json!(0));
    assert_eq!(default_of("yeban_query_project", "sort"), json!("default"));
    assert_eq!(default_of("yeban_render_master", "channels"), json!(2));
    assert_eq!(
        default_of("yeban_render_master", "maxSampleFrames"),
        json!(134_217_728)
    );
    assert_eq!(
        default_of("yeban_render_master", "targetTruePeakDb"),
        json!(-1.0)
    );
    assert_eq!(
        default_of("yeban_render_master", "automationDetail"),
        json!("summary")
    );
    assert_eq!(
        default_of("yeban_propose_section", "autoMerge"),
        json!(false)
    );
    assert_eq!(
        default_of("yeban_propose_section", "velocityMin"),
        json!(96)
    );
    assert_eq!(
        default_of("yeban_propose_section", "materialSource"),
        json!("project")
    );
    assert_eq!(default_of("yeban_record_wav", "seconds"), json!(2.0));
    assert_eq!(default_of("yeban_midi_input_probe", "seconds"), json!(3.0));
    assert_eq!(
        default_of("yeban_audition_proposal", "seconds"),
        json!(10.0)
    );
    assert_eq!(default_of("yeban_list_presets", "kind"), json!("all"));
    assert_eq!(
        default_of("yeban_apply_preset", "categories"),
        json!(["instrument", "strip", "effects", "sends", "macros", "mix"])
    );
    assert_eq!(default_of("get_song_overview", "scoreOnly"), json!(true));
    assert_eq!(
        default_of("get_song_overview", "expected_levels"),
        json!({})
    );
}

#[test]
fn context_dependent_params_carry_no_fake_default() {
    // 缺省随工程/流派/环境移动，或缺席即无语义：不得广播常数 default。
    for (tool, param) in [
        ("yeban_render_master", "sampleRate"),      // 工程采样率
        ("yeban_render_master", "threads"),         // 可用并行度
        ("yeban_render_master", "targetLufs"),      // 缺席 = 不施加增益
        ("yeban_render_master", "outputs"),         // 缺席 = 旧单输出，显式 [] 非法
        ("yeban_propose_section", "swingPermille"), // 流派登记值
        ("yeban_propose_section", "melodySeed"),    // 段落派生
        ("yeban_list_presets", "limit"),            // 缺席 = 不限
        ("yeban_set_macro", "mappings"),            // [] = 清空，与缺席不同义
        ("synthesize_singing", "service_url"),      // 环境变量优先
        ("yeban_query_project", "idempotencyKey"),  // 无值语义
    ] {
        assert_eq!(
            default_of(tool, param),
            Value::Null,
            "{tool}.{param} must not carry a constant default"
        );
    }
}

#[test]
fn defaults_are_well_typed_and_cover_optional_params() {
    let catalog = yeban_mcp::tools::catalog();
    let tools = catalog["tools"].as_array().expect("tools array");
    let (mut optional, mut optional_with_default) = (0_usize, 0_usize);
    for tool in tools {
        let schema = &tool["inputSchema"];
        let required: Vec<&str> = schema["required"]
            .as_array()
            .map(|items| items.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        for (name, property) in schema["properties"].as_object().expect("properties") {
            let Some(default) = property.get("default") else {
                if !required.contains(&name.as_str()) {
                    optional += 1;
                }
                continue;
            };
            assert!(
                !required.contains(&name.as_str()),
                "{}.{name} is required but carries a default",
                tool["name"]
            );
            optional += 1;
            optional_with_default += 1;
            // type 可为单值或数组（timeSignature: ["string", "object"]）。
            let json_types: Vec<&str> = match &property["type"] {
                Value::String(single) => vec![single.as_str()],
                Value::Array(many) => many.iter().filter_map(Value::as_str).collect(),
                _ => Vec::new(),
            };
            let json_type = json_types.join("|");
            let typed = json_types.iter().any(|kind| match *kind {
                "boolean" => default.is_boolean(),
                "integer" => default.is_i64() || default.is_u64(),
                "number" => default.is_number(),
                "string" => default.is_string(),
                "array" => default.is_array(),
                "object" => default.is_object(),
                _ => false,
            });
            assert!(
                typed,
                "{}.{name} default {default} does not match type {json_type}",
                tool["name"]
            );
            if let Some(values) = property.get("enum").and_then(Value::as_array) {
                assert!(
                    values.contains(default),
                    "{}.{name} default {default} not in enum {values:?}",
                    tool["name"]
                );
            }
        }
    }
    // 覆盖下限（不钉死计数）：常数缺省应覆盖过半可选参数。
    assert!(
        optional_with_default >= 200,
        "only {optional_with_default}/{optional} optional params carry a default"
    );
    // 语境相关可选参数（如 render_master.outputs、import_audio.relinkMissingAssetHash）
    // 缺席与 []/空串 不同义，按 context_dependent_params_carry_no_fake_default 不得写假缺省；
    // 保留接近一半（≥49%）的比例守卫避免未来大批漏标 default。
    assert!(
        optional_with_default * 100 >= optional * 49,
        "only {optional_with_default}/{optional} optional params carry a default"
    );
}
