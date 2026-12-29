//! Genre recipe MCP entry regression tests (ISS-MY85BQPD-676A8B).
use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::{ToolCall, tool, tool_names};

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({"name": name, "arguments": args}))).expect("parse ToolCall")
}
fn run(d: &mut Domain, name: &str, args: Value) -> Value {
    let plan = domain::plan(d, &call(name, args)).expect("plan");
    domain::apply(d, plan).expect("apply").to_value()["data"].clone()
}
#[test]
fn genre_recipe_list_and_apply_starter_project() {
    assert!(
        tool_names().contains(&"yeban_genre_recipe"),
        "tool registered"
    );
    assert!(tool("yeban_genre_recipe").is_some());
    let dir = std::env::temp_dir().join(format!("yeban-genre-recipe-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("p.yeban");
    let mut d = Domain::new();
    run(
        &mut d,
        "yeban_open_project",
        json!({"path": path.to_string_lossy(), "create": true}),
    );
    let listed = domain::execute(
        &mut d,
        &call("yeban_genre_recipe", json!({"action":"list"})),
    )
    .expect("list");
    assert_eq!(listed["data"]["total"], json!(53), "{listed}");
    assert_eq!(listed["data"]["recipes"].as_array().unwrap().len(), 53);
    let applied = domain::execute(
        &mut d,
        &call(
            "yeban_genre_recipe",
            json!({"action":"apply","recipeId":"dubstep"}),
        ),
    )
    .expect("apply");
    assert_eq!(applied["data"]["applied"], json!(true), "{applied}");
    assert_eq!(applied["data"]["bpm"], json!(141.5));
    assert_eq!(
        domain::execute(
            &mut d,
            &call(
                "yeban_genre_recipe",
                json!({"action":"apply","recipeId":"nope"})
            )
        )
        .unwrap()["error"]["data"]["reason"],
        json!("genreRecipeNotFound")
    );
    let _ = std::fs::remove_dir_all(&dir);
}
