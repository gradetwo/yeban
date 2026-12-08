//! T-FIX-1023：MCP 文件落点统一准入门（真实工具层判据）。
//!
//! 每条拒绝都读回目标字节，证明"拒绝"不是只查了源码/字符串，而是真的没写盘。
//! ARA 无活跃工程分支另有下方工具层判据：门在会话查找之前执行，不需要真实 ARA 会话。
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::dispatch::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_mcp::tools::ErrorCode;
use yeban_model::EntityId;

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-output-gate-{tag}-{}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }

    fn join(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn fresh_dispatcher() -> (Dispatcher, String) {
    let token = BearerToken::generate().token;
    let auth = format!("Bearer {}", token.expose());
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(1_760_000_000_000);
    (dispatcher, auth)
}

macro_rules! mcp {
    ($d:expr, $a:expr, $name:expr, $args:expr $(,)?) => {
        call(&mut $d, &$a, $name, $args)
    };
}

fn call(dispatcher: &mut Dispatcher, auth: &str, name: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments},
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(auth), &line);
    let response = outcome.response.expect("必须有响应");
    response
        .result
        .unwrap_or_else(|| panic!("工具 {name} 走到了 JSON-RPC 层错误: {:?}", response.error))
}

fn assert_tool_error(value: &Value, expected: ErrorCode) {
    assert_eq!(value["status"], "error", "必须是领域失败: {value}");
    assert_eq!(
        value["error"]["code"],
        expected.as_str(),
        "错误码必须稳定: {value}"
    );
    assert!(
        value["error"]["data"]["rule"].as_str().is_some()
            || value["error"]["data"]["reason"].as_str().is_some(),
        "拒绝必须给出结构化 rule/reason: {value}"
    );
}

fn open_new(dispatcher: &mut Dispatcher, auth: &str, path: &Path) -> Vec<u8> {
    fs::create_dir_all(path.parent().expect("工程必须有父目录")).expect("建工程目录");
    let opened = call(
        dispatcher,
        auth,
        "yeban_open_project",
        json!({ "path": path.display().to_string(), "create": true }),
    );
    assert_eq!(opened["status"], "success", "打开必须成功: {opened}");
    fs::read(path).expect("工程必须已落盘")
}

#[test]
fn existing_yeban_target_is_refused_and_bytes_are_untouched() {
    let scratch = Scratch::new("existing-project");
    let active = scratch.join("active.yeban");
    let victim = scratch.join("victim.yeban");
    let (mut dispatcher, auth) = fresh_dispatcher();
    open_new(&mut dispatcher, &auth, &active);
    fs::write(&victim, b"victim-project-bytes").expect("写受害工程");
    let before = fs::read(&victim).expect("读受害工程");

    let failed = mcp!(
        dispatcher,
        auth,
        "yeban_render_master",
        json!({
            "path": victim.display().to_string(),
            "format": "wav",
            "durationSeconds": 0.25,
        }),
    );
    assert_tool_error(&failed, ErrorCode::InvalidParameterRange);
    assert_eq!(
        fs::read(&victim).expect("受害工程还在"),
        before,
        "拒绝后一个字节都不许变"
    );
}

#[test]
fn wrong_render_extension_is_refused() {
    let scratch = Scratch::new("wrong-ext");
    let active = scratch.join("active.yeban");
    let output = scratch.join("mix.mp3");
    let (mut dispatcher, auth) = fresh_dispatcher();
    open_new(&mut dispatcher, &auth, &active);

    let failed = mcp!(
        dispatcher,
        auth,
        "yeban_render_master",
        json!({
            "path": output.display().to_string(),
            "format": "wav",
            "durationSeconds": 0.25,
        }),
    );
    assert_tool_error(&failed, ErrorCode::InvalidParameterRange);
    assert!(!output.exists(), "plan 拒绝阶段不许留下任何产物");
}

#[cfg(unix)]
#[test]
fn symlink_to_project_is_refused_and_project_bytes_are_untouched() {
    use std::os::unix::fs::symlink;

    let scratch = Scratch::new("symlink-project");
    let active = scratch.join("active.yeban");
    let link = scratch.join("looks-like.wav");
    let (mut dispatcher, auth) = fresh_dispatcher();
    open_new(&mut dispatcher, &auth, &active);
    symlink(&active, &link).expect("建符号链接");
    let before = fs::read(&active).expect("读工程");

    let failed = mcp!(
        dispatcher,
        auth,
        "yeban_render_master",
        json!({
            "path": link.display().to_string(),
            "format": "wav",
            "durationSeconds": 0.25,
        }),
    );
    assert_tool_error(&failed, ErrorCode::InvalidParameterRange);
    assert_eq!(
        fs::read(&active).expect("工程还在"),
        before,
        "不得写穿符号链接覆写工程"
    );
}

#[test]
fn legal_wav_export_still_succeeds() {
    let scratch = Scratch::new("legal-wav");
    let active = scratch.join("active.yeban");
    let output = scratch.join("mixdown.wav");
    let (mut dispatcher, auth) = fresh_dispatcher();
    open_new(&mut dispatcher, &auth, &active);

    let rendered = mcp!(
        dispatcher,
        auth,
        "yeban_render_master",
        json!({
            "path": output.display().to_string(),
            "format": "wav",
            "durationSeconds": 0.25,
        }),
    );
    assert_eq!(
        rendered["status"], "success",
        "普通 .wav 导出必须放行: {rendered}"
    );
    assert!(output.is_file(), "产物必须真的落盘");
    assert!(
        fs::metadata(&output).expect("产物元数据").len() > 44,
        "WAV 不能只有空头"
    );
}

#[test]
fn save_as_to_existing_project_still_conflicts_and_bytes_are_untouched() {
    let scratch = Scratch::new("save-as");
    let active = scratch.join("active.yeban");
    let target = scratch.join("existing.yeban");
    let (mut dispatcher, auth) = fresh_dispatcher();
    open_new(&mut dispatcher, &auth, &active);
    fs::write(&target, b"existing-sentinel").expect("写既有目标");
    let before = fs::read(&target).expect("读既有目标");

    let failed = mcp!(
        dispatcher,
        auth,
        "yeban_save_project",
        json!({
            "path": target.display().to_string(),
            "force": true,
        }),
    );
    assert_tool_error(&failed, ErrorCode::Conflict);
    assert_eq!(
        failed["error"]["data"]["reason"], "saveAsTargetExists",
        "既有目标的冲突语义必须保持: {failed}"
    );
    assert_eq!(
        fs::read(&target).expect("既有目标还在"),
        before,
        "冲突后字节不变"
    );
}

#[test]
fn create_and_save_as_require_the_yeban_extension() {
    let scratch = Scratch::new("project-ext");
    let active = scratch.join("active.yeban");
    let (mut dispatcher, auth) = fresh_dispatcher();
    open_new(&mut dispatcher, &auth, &active);

    let bad_create = scratch.join("new.mp3");
    let failed = mcp!(
        dispatcher,
        auth,
        "yeban_open_project",
        json!({ "path": bad_create.display().to_string(), "create": true }),
    );
    assert_tool_error(&failed, ErrorCode::InvalidParameterRange);
    assert!(!bad_create.exists(), "新建被拒时不许造文件");

    let bad_save_as = scratch.join("copy.wav");
    let failed = mcp!(
        dispatcher,
        auth,
        "yeban_save_project",
        json!({ "path": bad_save_as.display().to_string(), "force": true }),
    );
    assert_tool_error(&failed, ErrorCode::InvalidParameterRange);
    assert!(!bad_save_as.exists(), "另存被拒时不许写盘");
}

#[cfg(unix)]
#[test]
fn stems_manifest_symlink_to_project_is_refused_before_rendering() {
    use std::os::unix::fs::symlink;

    let scratch = Scratch::new("stems-manifest");
    let active = scratch.join("active.yeban");
    let out_dir = scratch.join("stems");
    let (mut dispatcher, auth) = fresh_dispatcher();
    let active_bytes = open_new(&mut dispatcher, &auth, &active);
    fs::create_dir_all(&out_dir).expect("建分轨目录");
    symlink(&active, out_dir.join("stems-manifest.json")).expect("manifest 符号链接");

    let failed = mcp!(
        dispatcher,
        auth,
        "yeban_export_stems",
        json!({ "outDir": out_dir.display().to_string() }),
    );
    assert_tool_error(&failed, ErrorCode::InvalidParameterRange);
    assert_eq!(
        fs::read(&active).expect("工程还在"),
        active_bytes,
        "manifest 落点拒绝后工程字节不变"
    );
    let entry_count = fs::read_dir(&out_dir).expect("读分轨目录").count();
    assert!(entry_count >= 1, "分轨目录至少该有那条符号链接");
    assert_eq!(
        entry_count, 1,
        "manifest 被拒时目录里只该有那条符号链接，不许先渲染/写分轨"
    );
}

#[test]
fn ara_render_without_active_project_refuses_protected_target_before_session_lookup() {
    let scratch = Scratch::new("ara-no-active");
    let victim = scratch.join("victim.yeban");
    fs::write(&victim, b"victim-project-bytes").expect("写受害工程");
    let before = fs::read(&victim).expect("读受害工程");
    let (mut dispatcher, auth) = fresh_dispatcher();

    // 没有活跃工程，会话 id 也不存在；门必须先于会话查找拒绝危险落点。
    let failed = mcp!(
        dispatcher,
        auth,
        "yeban_ara_render",
        json!({
            "sessionId": "ara-999",
            "outPath": victim.display().to_string(),
        }),
    );
    assert_tool_error(&failed, ErrorCode::InvalidParameterRange);
    assert_eq!(
        fs::read(&victim).expect("受害工程还在"),
        before,
        "无活跃工程的 ARA 渲染拒绝后字节不变"
    );
}

#[test]
fn save_as_to_a_new_yeban_path_still_succeeds() {
    let scratch = Scratch::new("save-as-new");
    let active = scratch.join("active.yeban");
    let target = scratch.join("copy.yeban");
    let (mut dispatcher, auth) = fresh_dispatcher();
    let active_bytes = open_new(&mut dispatcher, &auth, &active);

    let saved = mcp!(
        dispatcher,
        auth,
        "yeban_save_project",
        json!({ "path": target.display().to_string() }),
    );
    assert_eq!(saved["status"], "success", "新路径另存必须成功: {saved}");
    assert!(target.is_file(), "另存目标必须真的落盘");
    assert_eq!(
        fs::read(&active).expect("原工程还在"),
        active_bytes,
        "另存不应改写原工程"
    );
}

#[test]
fn stems_out_dir_cannot_be_a_project_or_lock_file() {
    let scratch = Scratch::new("stems-outdir");
    let active = scratch.join("active.yeban");
    let lock = scratch.join("victim.yeban.lock");
    let (mut dispatcher, auth) = fresh_dispatcher();
    let active_bytes = open_new(&mut dispatcher, &auth, &active);
    fs::write(&lock, b"lock-sentinel").expect("写锁文件");

    let failed = mcp!(
        dispatcher,
        auth,
        "yeban_export_stems",
        json!({ "outDir": active.display().to_string() }),
    );
    assert_tool_error(&failed, ErrorCode::InvalidParameterRange);
    assert_eq!(
        fs::read(&active).expect("工程还在"),
        active_bytes,
        "outDir 撞工程拒绝后字节不变"
    );

    let failed = mcp!(
        dispatcher,
        auth,
        "yeban_export_stems",
        json!({ "outDir": lock.display().to_string() }),
    );
    assert_tool_error(&failed, ErrorCode::InvalidParameterRange);
    assert_eq!(
        fs::read(&lock).expect("锁还在"),
        b"lock-sentinel",
        "outDir 撞锁文件拒绝后字节不变"
    );
}
