//! Genre recipe companion-field rejection (ISS-MYCK5CMT-44F023, T-FIX-2021386).
//! `query` is list-only and `recipeId` is apply-only; giving either to the
//! other action must fail loudly instead of being silently ignored.
use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(args: Value) -> ToolCall {
    ToolCall::from_params(Some(
        &json!({"name": "yeban_genre_recipe", "arguments": args}),
    ))
    .expect("parse ToolCall")
}

#[test]
fn genre_recipe_companion_fields_rejected_both_ways() {
    let dir = std::env::temp_dir().join(format!("yeban-genre-companion-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("p.yeban");
    let mut d = Domain::new();
    domain::execute(
        &mut d,
        &ToolCall::from_params(Some(&json!({
            "name": "yeban_open_project",
            "arguments": {"path": path.to_string_lossy(), "create": true}
        })))
        .expect("parse open"),
    )
    .expect("open project");

    // list + recipeId (even a bogus one) must not silently succeed.
    let listed = domain::execute(
        &mut d,
        &call(json!({"action": "list", "recipeId": "bogus-xyz", "query": "trap"})),
    )
    .expect("execute list+recipeId");
    assert_eq!(
        listed["error"]["data"]["reason"],
        json!("companionParameterNotApplicable"),
        "{listed}"
    );
    assert_eq!(listed["error"]["data"]["parameter"], json!("recipeId"));

    // apply + query must not apply while silently dropping the query.
    let applied = domain::execute(
        &mut d,
        &call(json!({"action": "apply", "recipeId": "trap", "query": "ambient"})),
    )
    .expect("execute apply+query");
    assert_eq!(
        applied["error"]["data"]["reason"],
        json!("companionParameterNotApplicable"),
        "{applied}"
    );
    assert_eq!(applied["error"]["data"]["parameter"], json!("query"));

    // Clean forms still work.
    let clean_list = domain::execute(&mut d, &call(json!({"action": "list", "query": "trap"})))
        .expect("clean list");
    assert_eq!(clean_list["data"]["count"], json!(1), "{clean_list}");
    let clean_apply = domain::execute(
        &mut d,
        &call(json!({"action": "apply", "recipeId": "trap"})),
    )
    .expect("clean apply");
    assert_eq!(clean_apply["data"]["applied"], json!(true), "{clean_apply}");
    let _ = std::fs::remove_dir_all(&dir);
}
