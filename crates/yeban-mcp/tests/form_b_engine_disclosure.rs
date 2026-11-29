//! T-FIX-862：形态 B（独立 stdio 进程）的引擎工具可用性标注。
//!
//! - `tools/list` 的两个工具描述必须**明示**形态 B 行为，客户端不在列表阶段
//!   误判为可用；
//! - 响应侧已有的 `unavailable` 来源标记必须保持"响亮不知道"（⛔ 不是静默 null）。
//!
//! 红对照：把 `tools.rs` 里 `yeban_query_engine_state` 的 `summary` 改回旧文本
//! （或直接删掉静态 schema 里的同段说明）⇒ 前两条判据即红。

use serde_json::Value;
use std::path::Path;

use yeban_mcp::domain::engine_state::engine_value;
use yeban_mcp::tools;
use yeban_model::samples::filled_project;

fn broadcast_description(name: &str) -> String {
    tools::tool(name)
        .unwrap_or_else(|| panic!("工具 `{name}` 必须在注册表里"))
        .descriptor()["description"]
        .as_str()
        .expect("description 必须是字符串")
        .to_owned()
}

fn registered_description(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas/mcp-tools.schema.json");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("读 {} 失败: {error}", path.display()));
    let schema: Value = serde_json::from_str(&text).expect("schema 必须是合法 JSON");
    schema["definitions"]["ExtensionToolArguments"]["$defs"][name]["description"]
        .as_str()
        .expect("登记 schema 里必须有 description")
        .to_owned()
}

#[test]
fn query_engine_state_discloses_form_b_in_tools_list() {
    let description = broadcast_description("yeban_query_engine_state");
    for marker in ["形态 B", "独立 stdio", "null", "unavailable", "不静默"] {
        assert!(
            description.contains(marker),
            "tools/list 描述必须明示形态 B 行为 `{marker}`: {description}"
        );
    }
}

#[test]
fn launch_scene_discloses_form_b_in_tools_list() {
    let description = broadcast_description("yeban_launch_scene");
    for marker in ["形态 B", "独立 stdio", "engineUnavailable"] {
        assert!(
            description.contains(marker),
            "tools/list 描述必须明示形态 B 行为 `{marker}`: {description}"
        );
    }
}

#[test]
fn checked_in_schema_descriptions_carry_the_same_disclosure() {
    for name in ["yeban_query_engine_state", "yeban_launch_scene"] {
        let description = registered_description(name);
        for marker in ["形态 B", "独立 stdio"] {
            assert!(
                description.contains(marker),
                "schemas/mcp-tools.schema.json 的 `{name}` 描述也必须明示形态 B: {description}"
            );
        }
    }
}

#[test]
fn form_b_response_markers_are_loud_unavailable_not_silent_null() {
    let project = filled_project();
    let engine = engine_value(&project, None, None, None);
    assert_eq!(engine["mirrorPresent"], false, "形态 B 没有宿主镜像");
    assert!(
        engine["bufferFrames"].is_null(),
        "读不到就是 null，⛔ 不编造 128/256"
    );
    assert_eq!(engine["bufferSource"], "unavailable");
    assert_eq!(engine["pdcSource"], "unavailable");
    assert_eq!(engine["sceneLaunchesAppliedSource"], "unavailable");
}
