//! T-FIX-1145：`yeban_export_logic` / `yeban_export_als` 的端到端判据。
//!
//! ## 判据地图
//!
//! | # | 判据 | 可被什么注入破坏 |
//! | :--- | :--- | :--- |
//! | 1 | 两个工具在默认构建里也**注册**且 `sideEffect=disk`、schema enum 同步 | 只加实现不加注册表 / 契约 |
//! | 2 | Logic：一次 `tools/call` 真的写出 `.logicx` bundle；回执的每个文件都在盘上，`mappedRegions`/`mappedNotes`/`losses` 与共享映射一致 | 回执抄内存、文件没落盘、损失表被裁掉 |
//! | 3 | ALS：一次 `tools/call` 真的写出 Gzip XML；回执带 `path`/`bytes`/`mapped*`/`losses`/`durabilityWarning` | 只回字节不落盘、损失表被裁掉、durability 被静默丢弃 |
//! | 4 | `dryRun` 不落盘（bundle 目录与 `.als` 文件都不存在） | dryRun 真写盘 |
//! | 5 | 无活跃工程 / 落点冲突 ⇒ 响亮失败且一个字节都不写 | 静默成功 / 先写一半再报错 |
//!
//! ⚠ 正向的 #2/#3/#4 需要构建时开 `experimental-logic-export` /
//! `experimental-als-export`；默认构建只跑 #1（注册表与契约是静态读数）。

#![cfg_attr(
    not(any(
        feature = "experimental-logic-export",
        feature = "experimental-als-export"
    )),
    allow(dead_code)
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use yeban_mcp::dispatch::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_mcp::tools::{self, SideEffect};
use yeban_model::YebanProjectV1;

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |delta| delta.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-export-logic-als-{}-{tag}-{nanos}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn make_dispatcher(project: Option<&YebanProjectV1>, path: &Path) -> (Dispatcher, String) {
    let token = BearerToken::generate().token;
    let auth = format!("Bearer {}", token.expose());
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(1_760_000_000_000);
    if let Some(project) = project {
        dispatcher
            .domain_mut()
            .open_in_memory(path.to_path_buf(), project.clone(), false)
            .expect("注入夹具工程");
    }
    (dispatcher, auth)
}

fn call(dispatcher: &mut Dispatcher, auth: &str, tool: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "t",
        "method": "tools/call",
        "params": {"name": tool, "arguments": arguments}
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(auth), &line);
    let response = outcome.response.expect("必须有响应");
    match (response.result, response.error) {
        (Some(result), None) => result,
        (None, Some(error)) => panic!("工具路径上不该有 JSON-RPC 错误: {error:?}"),
        other => panic!("result 与 error 必须恰好一个: {other:?}"),
    }
}

fn success(dispatcher: &mut Dispatcher, auth: &str, tool: &str, arguments: Value) -> Value {
    let response = call(dispatcher, auth, tool, arguments);
    assert_eq!(response["status"], "success", "{tool} 必须成功: {response}");
    response["data"].clone()
}

fn domain_failure(dispatcher: &mut Dispatcher, auth: &str, tool: &str, arguments: Value) -> Value {
    let response = call(dispatcher, auth, tool, arguments);
    assert_eq!(
        response["status"], "error",
        "{tool} 必须响亮失败: {response}"
    );
    response["error"].clone()
}

fn scratch_project() -> YebanProjectV1 {
    YebanProjectV1 {
        title: "logic als fixture".to_owned(),
        ..YebanProjectV1::default()
    }
}

#[test]
fn the_two_new_tools_are_registered_with_disk_side_effects() {
    for name in ["yeban_export_logic", "yeban_export_als"] {
        let spec = tools::tool(name).unwrap_or_else(|| panic!("{name} 必须注册"));
        assert_eq!(spec.side_effect, SideEffect::Disk, "{name} 必须写盘");
        assert_eq!(spec.scope, yeban_mcp::security::Scope::AppAdmin);
    }
    let schema = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas/mcp-tools.schema.json"),
    )
    .expect("读契约");
    let schema: Value = serde_json::from_str(&schema).expect("契约是 JSON");
    let names = schema["definitions"]["ToolCall"]["properties"]["name"]["enum"]
        .as_array()
        .expect("name.enum");
    for name in ["yeban_export_logic", "yeban_export_als"] {
        assert!(
            names.iter().any(|value| value == name),
            "schema enum 必须含 {name}"
        );
    }
}

#[cfg(feature = "experimental-logic-export")]
#[test]
fn logic_export_writes_a_real_bundle_and_reports_losses_and_dry_run_does_not_write() {
    let scratch = Scratch::new("logic");
    let project = scratch_project();
    let project_path = scratch.dir.join("fixture.yeban");
    let (mut dispatcher, auth) = make_dispatcher(Some(&project), &project_path);

    let out = scratch.dir.join("out");
    let data = success(
        &mut dispatcher,
        &auth,
        "yeban_export_logic",
        json!({"path": out.display().to_string()}),
    );
    let directory = PathBuf::from(data["directory"].as_str().expect("directory"));
    assert_eq!(
        directory.file_name().and_then(|name| name.to_str()),
        Some("out.logicx"),
        "缺后缀必须补 .logicx"
    );
    assert!(directory.is_dir(), "bundle 目录必须真实存在");
    let files = data["files"].as_array().expect("files[]");
    assert!(!files.is_empty(), "bundle 至少应有一个文件");
    for file in files {
        let path = directory.join(file["path"].as_str().expect("path"));
        assert!(path.is_file(), "回执里的每个文件都必须在盘上: {path:?}");
        assert!(
            path.metadata().expect("metadata").len() > 0,
            "文件不能是空的: {path:?}"
        );
        assert_eq!(
            file["bytes"].as_u64(),
            Some(path.metadata().expect("metadata").len())
        );
    }
    assert!(data["mappedRegions"].as_u64().is_some());
    assert!(data["mappedNotes"].as_u64().is_some());
    assert!(data["losses"].as_array().is_some(), "losses 必须是数组");
    assert!(
        !data["losses"].as_array().expect("losses").is_empty(),
        "含未映射构造的工程必须如实登记 losses"
    );
    assert!(data["durabilityWarnings"].as_array().is_some());

    // dryRun：同一份预览，但一个字节都不写。
    let dry_dir = scratch.dir.join("dry");
    let dry = success(
        &mut dispatcher,
        &auth,
        "yeban_export_logic",
        json!({"path": dry_dir.display().to_string(), "dryRun": true}),
    );
    assert_eq!(dry["dryRun"], true);
    assert_eq!(dry["stateUnchanged"], true);
    assert!(
        !dry_dir.with_extension("logicx").exists(),
        "dryRun 不得创建 bundle 目录"
    );
    assert_eq!(
        dry["preview"]["mappedRegions"], data["mappedRegions"],
        "dryRun 与真调用必须同一份映射读数"
    );
}

#[cfg(feature = "experimental-logic-export")]
#[test]
fn logic_export_fails_loudly_without_active_project_and_on_conflict() {
    let scratch = Scratch::new("logic-negative");
    let (mut dispatcher, auth) = make_dispatcher(None, &scratch.dir.join("none.yeban"));
    let error = domain_failure(
        &mut dispatcher,
        &auth,
        "yeban_export_logic",
        json!({"path": scratch.dir.join("out").display().to_string()}),
    );
    assert_eq!(error["code"], "NO_ACTIVE_PROJECT");
    assert!(
        !scratch.dir.join("out.logicx").exists(),
        "无活跃工程时不得创建任何目录"
    );

    let project = scratch_project();
    let (mut dispatcher, auth) =
        make_dispatcher(Some(&project), &scratch.dir.join("fixture.yeban"));
    let blocked = scratch.dir.join("blocked.logicx");
    fs::write(&blocked, b"not a directory").expect("造冲突");
    let error = domain_failure(
        &mut dispatcher,
        &auth,
        "yeban_export_logic",
        json!({"path": blocked.display().to_string()}),
    );
    assert_eq!(error["code"], "INVALID_PARAMETER_RANGE");
    assert_eq!(error["data"]["errorKind"], "notADirectory");
    assert_eq!(
        fs::read(&blocked).expect("原文件仍在"),
        b"not a directory",
        "冲突时不得覆盖原文件"
    );
}

#[cfg(feature = "experimental-als-export")]
#[test]
fn als_export_writes_a_gzip_live_set_and_dry_run_does_not_write() {
    let scratch = Scratch::new("als");
    let project = scratch_project();
    let project_path = scratch.dir.join("fixture.yeban");
    let (mut dispatcher, auth) = make_dispatcher(Some(&project), &project_path);

    let out = scratch.dir.join("out.als");
    let data = success(
        &mut dispatcher,
        &auth,
        "yeban_export_als",
        json!({"path": out.display().to_string()}),
    );
    assert!(out.is_file(), "`.als` 必须真实存在");
    assert_eq!(
        data["path"].as_str(),
        Some(out.display().to_string().as_str())
    );
    assert_eq!(
        data["bytes"].as_u64(),
        Some(out.metadata().expect("metadata").len())
    );
    assert!(data["bytes"].as_u64().unwrap_or(0) > 0);
    let bytes = fs::read(&out).expect("读 .als");
    assert_eq!(&bytes[..2], &[0x1f, 0x8b], "必须是 Gzip 头");
    assert!(data["mappedTracks"].as_u64().is_some());
    assert!(data["mappedClips"].as_u64().is_some());
    assert!(data["mappedNotes"].as_u64().is_some());
    assert!(data["losses"].as_array().is_some(), "losses 必须是数组");
    assert!(
        !data["losses"].as_array().expect("losses").is_empty(),
        "含未映射构造的工程必须如实登记 losses"
    );
    assert!(
        data.get("durabilityWarning").is_some(),
        "durabilityWarning 键必须在场（无警告为 null）"
    );
    assert!(
        data.get("tempName").is_some(),
        "tempName 键必须在场（与 GUI Report 对账）"
    );

    let dry_out = scratch.dir.join("dry.als");
    let dry = success(
        &mut dispatcher,
        &auth,
        "yeban_export_als",
        json!({"path": dry_out.display().to_string(), "dryRun": true}),
    );
    assert_eq!(dry["dryRun"], true);
    assert_eq!(dry["stateUnchanged"], true);
    assert!(!dry_out.exists(), "dryRun 不得写 .als 文件");
    assert_eq!(dry["preview"]["bytes"], data["bytes"]);
}

#[cfg(feature = "experimental-als-export")]
#[test]
fn als_export_fails_loudly_without_active_project_and_on_conflict() {
    let scratch = Scratch::new("als-negative");
    let (mut dispatcher, auth) = make_dispatcher(None, &scratch.dir.join("none.yeban"));
    let error = domain_failure(
        &mut dispatcher,
        &auth,
        "yeban_export_als",
        json!({"path": scratch.dir.join("out.als").display().to_string()}),
    );
    assert_eq!(error["code"], "NO_ACTIVE_PROJECT");
    assert!(
        !scratch.dir.join("out.als").exists(),
        "无活跃工程时不得写任何文件"
    );

    let project = scratch_project();
    let (mut dispatcher, auth) =
        make_dispatcher(Some(&project), &scratch.dir.join("fixture.yeban"));
    let blocked = scratch.dir.join("blocked.als");
    fs::create_dir_all(&blocked).expect("造目录冲突");
    let error = domain_failure(
        &mut dispatcher,
        &auth,
        "yeban_export_als",
        json!({"path": blocked.display().to_string()}),
    );
    assert_eq!(error["code"], "INVALID_PARAMETER_RANGE");
    assert_eq!(error["data"]["errorKind"], "targetIsDirectory");
    assert!(blocked.is_dir(), "冲突的目录不得被替换");
}
