//! T-FIX-2005467：静态契约 `schemas/mcp-tools.schema.json` 必须覆盖
//! `effect_params::recognised_names()` 的全部拼写（含 eq_mid2 三项）。
//!
//! 红对照：在补 schema 之前，本判据因 `eq_mid2_gain` / `eq_mid2_freq` /
//! `eq_mid2_q`（及三条别名）缺项而失败；补齐后全绿。
//! 与 `trap_175` 不同，本判据读的是**静态 JSON**，不是运行时生成的
//! `op_schema::ops_items()` —— 那一条一直全绿，正是漏掉静态契约的原因。

use yeban_mcp::effect_params;

#[test]
fn static_schema_covers_every_recognised_spelling() {
    let schema: serde_json::Value =
        serde_json::from_str(include_str!("../../../schemas/mcp-tools.schema.json"))
            .expect("schema 必须是合法 JSON");
    let ops =
        schema["definitions"]["RegisteredToolArguments"]["$defs"]["yeban_edit_notes"]["properties"]
            ["ops"]["items"]["oneOf"]
            .as_array()
            .expect("yeban_edit_notes.ops.items.oneOf");
    let insert = ops
        .iter()
        .find(|branch| branch["title"] == "insertDevice")
        .expect("insertDevice 分支必须存在");
    let branches = insert["properties"]["device"]["properties"]["params"]["items"]["oneOf"]
        .as_array()
        .expect("device.params.items.oneOf");
    assert_eq!(branches.len(), 89, "每个规范参数一个静态分支");
    let published: Vec<&str> = branches
        .iter()
        .flat_map(|branch| {
            branch["properties"]["name"]["enum"]
                .as_array()
                .expect("name.enum")
                .iter()
                .map(|value| value.as_str().expect("enum 项必须是字符串"))
        })
        .collect();
    assert_eq!(published.len(), 147, "公告的拼写总数");
    let names = effect_params::recognised_names();
    assert_eq!(names.len(), 147, "词表拼写总数");
    for name in &names {
        assert!(
            published.iter().any(|item| item == name),
            "静态 schema 漏了 `{name}`（eq_mid2 三项补前本判据红）"
        );
    }
}
