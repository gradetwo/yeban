//! T-FIX-661：带 SFZ 独占组的预制套到带 `lane_chains` 的轨时，套用期
//! 必须给出确定结果 —— 冲突不可调和时拒绝且工程不变；同组键已收进同一
//! 条链（或轨无逐件链）时既有路径回归绿。
//!
//! | # | 判据 | 用例 |
//! | :--- | :--- | :--- |
//! | ① | 42/56 落不同 lane 链 ⇒ apply_preset 被拒、点名 off_by 与键、工程逐位不变 | `split_choke_group_is_rejected_and_project_unchanged` |
//! | ② | 同组键收进同一条链 ⇒ 只在套用期合并、apply 成功（choke 语义保留） | `choke_keys_in_one_chain_still_apply` |
//! | ③ | 无 `lane_chains` 的轨套同一预制 ⇒ 既有成功路径回归绿 | `track_without_lane_chains_still_applies` |
//!
//! 红对照（非空洞判据）在 `domain::preset::tests` 与 `yeban-render` 的
//! `choke_split_across_two_lane_chains_fails_at_render_source`：前者证明
//! 纯文本 `parse_text` 漏掉 include 里的独占组，后者证明渲染期守卫仍在。

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{Value, json};
use yeban_mcp::dispatch::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_model::samples::filled_project;
use yeban_model::{EntityId, LaneChainDef, YebanProjectV1};

const FLUTE_PATH: &str = "assets/samples/ixox-flute/Ixox Flute.sfz";

fn dispatcher_with_project(project: YebanProjectV1) -> Dispatcher {
    let token = BearerToken::generate().token;
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(1_760_000_000_000);
    dispatcher
        .domain_mut()
        .open_in_memory(
            std::env::temp_dir().join(format!(
                "yeban-mcp-lane-choke-{}-{}",
                std::process::id(),
                EntityId::new().to_canonical_string()
            )),
            project,
            false,
        )
        .expect("注入规范工程");
    dispatcher
}

/// 走真实 `tools/call` 管线，不预设成败。
fn call_any(dispatcher: &mut Dispatcher, name: &str, arguments: Value) -> Value {
    let auth = format!("Bearer {}", dispatcher.expected_token().expose());
    let line = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments},
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(&auth), &line);
    assert_eq!(
        outcome.error_code(),
        None,
        "`{name}` 不得产出 JSON-RPC 层错误: {outcome:?}"
    );
    outcome.response.expect("响应").result.expect("result")
}

fn apply_preset(dispatcher: &mut Dispatcher, track: &str, preset_id: &str) -> Value {
    call_any(
        dispatcher,
        "yeban_apply_preset",
        json!({
            "trackId": track,
            "presetId": preset_id,
            "categories": ["instrument"],
            "autoMerge": true,
        }),
    )
}

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-lane-choke-{}-{tag}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// `$HOME` 是进程级状态 ⇒ 改它的判据串行持 `ENV_LOCK`（与 `initial_cc.rs` 同口径）。
static ENV_LOCK: Mutex<()> = Mutex::new(());

struct HomeGuard {
    old_home: Option<String>,
    old_userprofile: Option<String>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl HomeGuard {
    fn redirect(dir: &Path) -> Self {
        let lock = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let old_home = std::env::var("HOME").ok();
        let old_userprofile = std::env::var("USERPROFILE").ok();
        // SAFETY: 持 ENV_LOCK；本测试进程内没有其它线程在此时改 `$HOME` / `$USERPROFILE`。
        unsafe {
            std::env::set_var("HOME", dir);
            std::env::set_var("USERPROFILE", dir);
        }
        Self {
            old_home,
            old_userprofile,
            _lock: lock,
        }
    }
}

impl Drop for HomeGuard {
    fn drop(&mut self) {
        // SAFETY: 与 `redirect` 同一条理由；恢复的是进入时读到的原值。
        unsafe {
            match &self.old_home {
                Some(value) => std::env::set_var("HOME", value),
                None => std::env::remove_var("HOME"),
            }
            match &self.old_userprofile {
                Some(value) => std::env::set_var("USERPROFILE", value),
                None => std::env::remove_var("USERPROFILE"),
            }
        }
    }
}

fn user_library_dir(home: &Path) -> PathBuf {
    // ISS-MX7VIGAN-6759A1：判据随平台走，与 yeban_model 的口径同源。
    #[cfg(target_os = "macos")]
    return home.join("Music").join("Audio Music Apps").join("Patches");
    #[cfg(target_os = "windows")]
    return home
        .join("AppData")
        .join("Roaming")
        .join("yeban")
        .join("presets");
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    return home
        .join(".local")
        .join("share")
        .join("yeban")
        .join("presets");
}

/// 造一份带独占组（42 off_by=10 触发、56 group=10 受害）的用户预制。
///
/// 工厂鼓预制的样本不在仓内，CI 上 apply 会被 `presetSamplesMissing` 拒绝；
/// 本判据只验独占组与 lane 链的套用期判定，故乐器改指内建静音 SFZ
/// （`sample=*silence` 不计声明样本，样本门放行）。预制本体走真实
/// `yeban_save_preset` 生成（绑工厂长笛满足 slug 登记），再改指乐器路径。
fn choke_preset_id() -> (Scratch, HomeGuard, String) {
    let scratch = Scratch::new("preset");
    let home = HomeGuard::redirect(&scratch.dir);
    let sfz = scratch.dir.join("choke.sfz");
    std::fs::write(
        &sfz,
        "<region> sample=*silence key=42 off_by=10\n<region> sample=*silence key=56 group=10\n",
    )
    .expect("写独占组 SFZ");

    let mut dispatcher = dispatcher_with_project(filled_project());
    let bass = dispatcher
        .domain()
        .active_project()
        .expect("工程")
        .tracks
        .values()
        .find(|track| track.name == "Bass")
        .map(|track| track.id.to_canonical_string())
        .expect("Bass");
    let bound = call_any(
        &mut dispatcher,
        "yeban_edit_notes",
        json!({
            "trackId": bass,
            "ops": [{"kind": "setTrackSampler", "trackId": bass, "sampler": FLUTE_PATH}],
            "autoMerge": true,
        }),
    );
    assert_eq!(bound["status"], "success", "{bound}");
    let saved = call_any(
        &mut dispatcher,
        "yeban_save_preset",
        json!({"trackId": bass, "name": "Choke Fixture"}),
    );
    assert_eq!(saved["status"], "success", "{saved}");
    let preset_id = saved["data"]["id"]
        .as_str()
        .expect("另存回执带 id")
        .to_owned();

    let library = user_library_dir(&scratch.dir);
    let files: Vec<PathBuf> = std::fs::read_dir(&library)
        .expect("读用户库")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .collect();
    assert_eq!(files.len(), 1, "用户库里恰一份预制: {files:?}");
    let text = std::fs::read_to_string(&files[0]).expect("读预制文件");
    let mut parsed: Value = serde_json::from_str(&text).expect("预制是 JSON");
    parsed["instrument_sfz"] = Value::from(sfz.display().to_string());
    std::fs::write(
        &files[0],
        serde_json::to_string(&parsed).expect("序列化预制"),
    )
    .expect("改写预制");
    (scratch, home, preset_id)
}

fn chain(keys: Vec<u8>, name: &str) -> LaneChainDef {
    LaneChainDef {
        keys,
        name: name.to_owned(),
        devices: Vec::new(),
        pan: None,
        gain_db: None,
    }
}

/// `filled_project()` 的 Bass 轨挂上给定逐件链，回 canonical track id。
fn project_with_chains(chains: Vec<LaneChainDef>) -> (YebanProjectV1, String) {
    let mut project = filled_project();
    let track = project
        .tracks
        .values()
        .find(|track| track.name == "Bass")
        .map(|track| track.id)
        .expect("filled_project 必须有 Bass 轨");
    project.tracks.get_mut(&track).expect("Bass").lane_chains = chains;
    project.validate().expect("逐件链夹具必须合法");
    (project, track.to_canonical_string())
}

/// ① 42（hats 链）与 56（splash 链）分属两条链 ⇒ 套用期就拒绝，工程逐位不变。
#[test]
fn split_choke_group_is_rejected_and_project_unchanged() {
    let (_scratch, _home, preset_id) = choke_preset_id();
    let (project, track) =
        project_with_chains(vec![chain(vec![42], "hats"), chain(vec![56], "splash")]);
    let mut dispatcher = dispatcher_with_project(project);
    let before = dispatcher.domain().active_project().expect("工程").clone();

    let result = apply_preset(&mut dispatcher, &track, &preset_id);
    assert_eq!(
        result["status"], "error",
        "跨链独占组必须在套用期被拒: {result}"
    );
    assert_eq!(
        result["error"]["code"], "INVALID_PARAMETER_RANGE",
        "{result}"
    );
    let data = &result["error"]["data"];
    assert_eq!(data["reason"], "laneChokeConflict", "{result}");
    assert_eq!(data["presetId"], preset_id, "{result}");
    assert_eq!(data["trackId"], track, "{result}");
    let detail = data["detail"].as_str().expect("detail 字符串");
    assert!(detail.contains("off_by=10"), "必须点名独占组号: {detail}");
    assert!(
        detail.contains("触发键 42") && detail.contains("受害键"),
        "必须点名触发键与受害键: {detail}"
    );
    assert!(
        data["hint"]
            .as_str()
            .is_some_and(|hint| hint.contains("lane_chains")),
        "必须给出补救办法: {result}"
    );
    let after = dispatcher.domain().active_project().expect("工程");
    assert_eq!(&before, after, "被拒时工程状态必须逐位不变");
}

/// ② 同一独占组的 42/56 收进一条链 ⇒ `adopt` 合并后不再冲突，套用成功。
#[test]
fn choke_keys_in_one_chain_still_apply() {
    let (_scratch, _home, preset_id) = choke_preset_id();
    let (project, track) = project_with_chains(vec![chain(vec![42, 56], "hats")]);
    let mut dispatcher = dispatcher_with_project(project);
    let result = apply_preset(&mut dispatcher, &track, &preset_id);
    assert_eq!(
        result["status"], "success",
        "同组键已并入一条链 ⇒ 套用期不得误拒: {result}"
    );
}

/// ③ 回归：无逐件链的轨套同一预制仍走既有成功路径。
#[test]
fn track_without_lane_chains_still_applies() {
    let (_scratch, _home, preset_id) = choke_preset_id();
    let mut dispatcher = dispatcher_with_project(filled_project());
    let track = dispatcher
        .domain()
        .active_project()
        .expect("工程")
        .tracks
        .values()
        .find(|track| track.name == "Bass")
        .map(|track| track.id.to_canonical_string())
        .expect("Bass");
    let result = apply_preset(&mut dispatcher, &track, &preset_id);
    assert_eq!(
        result["status"], "success",
        "无 lane_chains 的轨必须走既有成功路径: {result}"
    );
}
