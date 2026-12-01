//! T-FIX-2003839（ISS-MX4BUXSR-C3ABBE）：预制样本检查 `sample_status` 认采样库根，
//! 与渲染/装载侧共用同一套 SFZ 路径解析口径（采样库根 ⇒ 仓库根 ⇒ cwd；绝对路径只试它自己）。
//!
//! 本文件是**独立测试进程**：`YEBAN_SAMPLE_LIBRARY`、`$HOME` 与进程 `cwd` 都是进程级状态，
//! 全部判据串行持 [`ENV_LOCK`]，并通过 RAII 守卫恢复原值；所有临时文件落在
//! `std::env::temp_dir()` 下并在 `Drop` 时清理，不依赖真实用户目录。

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{Value, json};
use yeban_mcp::dispatch::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_model::EntityId;
use yeban_model::preset::{PRESET_FORMAT_VERSION, Preset, PresetScope};
use yeban_model::samples::filled_project;

/// 进程级环境状态的串行锁（`YEBAN_SAMPLE_LIBRARY` + `HOME`/`USERPROFILE` + `cwd`）。
static ENV_LOCK: Mutex<()> = Mutex::new(());

const SAMPLE_LIBRARY_ENV: &str = "YEBAN_SAMPLE_LIBRARY";
const DRUMS_FACTORY_PRESET_ID: &str = "sys:karoryfer-big-rusty-drums:drums-punchy-room";

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-2003839-{}-{tag}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }

    fn join(&self, rel: &str) -> PathBuf {
        self.dir.join(rel)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// 同时接管 `YEBAN_SAMPLE_LIBRARY`、`$HOME`/`$USERPROFILE` 与进程 `cwd` 的 RAII 守卫。
struct EnvSandbox {
    old_library: Option<OsString>,
    old_home: Option<OsString>,
    old_userprofile: Option<OsString>,
    old_cwd: PathBuf,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl EnvSandbox {
    fn enter(library_root: &Path, home_dir: &Path, cwd: &Path) -> Self {
        let lock = ENV_LOCK.lock().unwrap_or_else(|err| err.into_inner());
        let old_library = std::env::var_os(SAMPLE_LIBRARY_ENV);
        let old_home = std::env::var_os("HOME");
        let old_userprofile = std::env::var_os("USERPROFILE");
        let old_cwd = std::env::current_dir().expect("读取原 cwd");
        // SAFETY: 持 ENV_LOCK，且本文件为独立集成测试进程，无并发读写这些环境变量。
        unsafe {
            std::env::set_var(SAMPLE_LIBRARY_ENV, library_root);
            std::env::set_var("HOME", home_dir);
            std::env::set_var("USERPROFILE", home_dir);
        }
        std::env::set_current_dir(cwd).expect("切换临时 cwd");
        Self {
            old_library,
            old_home,
            old_userprofile,
            old_cwd,
            _lock: lock,
        }
    }
}

impl Drop for EnvSandbox {
    fn drop(&mut self) {
        let _ = std::env::set_current_dir(&self.old_cwd);
        // SAFETY: 仍持 ENV_LOCK，恢复进入前读取到的原值。
        unsafe {
            match &self.old_library {
                Some(v) => std::env::set_var(SAMPLE_LIBRARY_ENV, v),
                None => std::env::remove_var(SAMPLE_LIBRARY_ENV),
            }
            match &self.old_home {
                Some(v) => std::env::set_var("HOME", v),
                None => std::env::remove_var("HOME"),
            }
            match &self.old_userprofile {
                Some(v) => std::env::set_var("USERPROFILE", v),
                None => std::env::remove_var("USERPROFILE"),
            }
        }
    }
}

fn dispatcher_with_project() -> Dispatcher {
    let token = BearerToken::generate().token;
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(1_760_000_000_000);
    dispatcher
        .domain_mut()
        .open_in_memory_with_assets(
            std::env::temp_dir().join(format!("yeban-mcp-2003839-{}.yeban", std::process::id())),
            filled_project(),
            false,
            yeban_model::samples::filled_project_assets(),
        )
        .expect("注入规范工程");
    dispatcher
}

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

fn call(dispatcher: &mut Dispatcher, name: &str, arguments: Value) -> Value {
    let result = call_any(dispatcher, name, arguments);
    assert_eq!(result["status"], "success", "`{name}` 工具层失败: {result}");
    result["data"].clone()
}

fn track_id(dispatcher: &Dispatcher, name: &str) -> String {
    dispatcher
        .domain()
        .active_project()
        .expect("工程")
        .tracks
        .values()
        .find(|track| track.name == name)
        .unwrap_or_else(|| panic!("轨 `{name}` 不在规范工程里"))
        .id
        .to_canonical_string()
}

fn write_sfz_fixture(sfz_path: &Path, present_samples: &[&str], missing_samples: &[&str]) {
    let parent = sfz_path.parent().expect("SFZ 父目录");
    std::fs::create_dir_all(parent).expect("建 SFZ 目录");
    let mut sfz_body = String::from("<group>\n");
    for (idx, sample) in present_samples
        .iter()
        .chain(missing_samples.iter())
        .enumerate()
    {
        let key = 60 + idx;
        sfz_body.push_str(&format!("<region> key={key} sample={sample}\n"));
    }
    std::fs::write(sfz_path, sfz_body).expect("写 SFZ");
    for sample in present_samples {
        let sample_path = parent.join(sample);
        if let Some(dir) = sample_path.parent() {
            std::fs::create_dir_all(dir).expect("建样本目录");
        }
        std::fs::write(&sample_path, b"RIFFfakewav").expect("写样本占位文件");
    }
}

fn write_user_preset(home_dir: &Path, ulid: &str, instrument_sfz: &str) -> (String, Vec<u8>) {
    let preset_id = format!("user:{ulid}");
    let preset = Preset {
        format: PRESET_FORMAT_VERSION,
        id: preset_id.clone(),
        name: format!("fixture-{ulid}"),
        instrument: "fixture-pack".to_owned(),
        instrument_sfz: instrument_sfz.to_owned(),
        scope: PresetScope::Instrument,
        author: "test".to_owned(),
        version: "1.0.0".to_owned(),
        draft: false,
        strip: json!({}),
        saturation: None,
        reverb: None,
        convolution: None,
        delay: None,
        sends: Vec::new(),
        aux: None,
        mix: None,
        macros: Vec::new(),
        cc: BTreeMap::new(),
        devices: Vec::new(),
    };
    let bytes = serde_json::to_vec_pretty(&preset).expect("序列化预制");
    let patches_dir = home_dir
        .join("Music")
        .join("Audio Music Apps")
        .join("Patches");
    std::fs::create_dir_all(&patches_dir).expect("建用户预制目录");
    std::fs::write(patches_dir.join(format!("{ulid}.json")), &bytes).expect("写用户预制");
    (preset_id, bytes)
}

/// 核心判据（带红对照）：
/// - 样本按库布局装进临时采样库根（`YEBAN_SAMPLE_LIBRARY`），且进程 `cwd` 在仓库外；
/// - 修复前：`sample_status` 只查 cwd → 仓库根，库根专有包报 `presentSampleCount=null` +
///   `parseError: FileNotFound`；
/// - 修复后：`yeban_list_presets`（同时验证带 `assets/samples/` 前缀与不带前缀两种写法）
///   均准确报出 `declared=2, present=2, missing=0, parseError=null, requiresSamplePack=false`，
///   且 `yeban_apply_preset` 走同一 `sample_status` 正常套用。
#[test]
fn library_root_pack_is_resolved_regardless_of_cwd() {
    let scratch = Scratch::new("lib-root-complete");
    let library_root = scratch.join("library");
    let home_dir = scratch.join("home");
    let outside_cwd = scratch.join("outside-cwd");
    std::fs::create_dir_all(&library_root).expect("建库根");
    std::fs::create_dir_all(&home_dir).expect("建临时 home");
    std::fs::create_dir_all(&outside_cwd).expect("建仓库外 cwd");

    // 仅安装在采样库根（仓库里没有这个包）
    write_sfz_fixture(
        &library_root.join("t2003839-kit/Programs/kit.sfz"),
        &["../Samples/kick.wav", "../Samples/snare.wav"],
        &[],
    );
    let (id_with_prefix, _bytes_a) = write_user_preset(
        &home_dir,
        "01T2003839PREFIX0000000001",
        "assets/samples/t2003839-kit/Programs/kit.sfz",
    );
    let (id_bare, _bytes_b) = write_user_preset(
        &home_dir,
        "01T2003839BARE000000000002",
        "t2003839-kit/Programs/kit.sfz",
    );

    let _sandbox = EnvSandbox::enter(&library_root, &home_dir, &outside_cwd);
    let mut dispatcher = dispatcher_with_project();

    let listed = call(
        &mut dispatcher,
        "yeban_list_presets",
        json!({"kind": "user"}),
    );
    let presets = listed["presets"].as_array().expect("presets 数组");

    for expected_id in [&id_with_prefix, &id_bare] {
        let entry = presets
            .iter()
            .find(|item| item["id"].as_str() == Some(expected_id.as_str()))
            .unwrap_or_else(|| panic!("清单里必须找到 {expected_id}: {listed}"));
        let status = &entry["sampleStatus"];
        assert_eq!(status["parseError"], Value::Null, "{entry}");
        assert_eq!(status["declaredSampleCount"], 2, "{entry}");
        assert_eq!(status["presentSampleCount"], 2, "{entry}");
        assert_eq!(status["missingSampleCount"], 0, "{entry}");
        assert_eq!(entry["requiresSamplePack"], false, "{entry}");
    }

    let bass = track_id(&dispatcher, "Bass");
    let applied = call(
        &mut dispatcher,
        "yeban_apply_preset",
        json!({
            "trackId": bass,
            "presetId": id_with_prefix,
            "categories": ["instrument"],
            "autoMerge": true,
        }),
    );
    assert_eq!(applied["autoMerged"], true, "{applied}");
    assert!(
        applied["proposal"]["description"]
            .as_str()
            .is_some_and(|desc| desc.contains(&id_with_prefix)),
        "{applied}"
    );
}

/// 工厂预制在库根安装完整样本后，即使仓库根只有无音频文件的 SFZ 骨架、且进程 `cwd` 在仓库外，
/// 库根也必须优先于仓库根命中：`yeban_list_presets` 报完整样本，`yeban_apply_preset` 不再误拒。
#[test]
fn factory_preset_in_library_root_wins_over_repo_skeleton_and_apply_preset_matches() {
    let scratch = Scratch::new("factory-lib-wins");
    let library_root = scratch.join("library");
    let home_dir = scratch.join("home");
    let outside_cwd = scratch.join("outside-cwd");
    std::fs::create_dir_all(&library_root).expect("建库根");
    std::fs::create_dir_all(&home_dir).expect("建临时 home");
    std::fs::create_dir_all(&outside_cwd).expect("建仓库外 cwd");

    write_sfz_fixture(
        &library_root.join("karoryfer-big-rusty-drums/Programs/01-full.sfz"),
        &["../Samples/kick.wav", "../Samples/hat.wav"],
        &[],
    );

    let _sandbox = EnvSandbox::enter(&library_root, &home_dir, &outside_cwd);
    let mut dispatcher = dispatcher_with_project();

    let listed = call(
        &mut dispatcher,
        "yeban_list_presets",
        json!({"kind": "system"}),
    );
    let drums = listed["presets"]
        .as_array()
        .expect("presets 数组")
        .iter()
        .find(|item| item["id"].as_str() == Some(DRUMS_FACTORY_PRESET_ID))
        .unwrap_or_else(|| panic!("系统清单里必须找到 {DRUMS_FACTORY_PRESET_ID}: {listed}"));
    assert_eq!(drums["sampleStatus"]["parseError"], Value::Null, "{drums}");
    assert_eq!(drums["sampleStatus"]["declaredSampleCount"], 2, "{drums}");
    assert_eq!(drums["sampleStatus"]["presentSampleCount"], 2, "{drums}");
    assert_eq!(drums["sampleStatus"]["missingSampleCount"], 0, "{drums}");
    assert_eq!(drums["requiresSamplePack"], false, "{drums}");

    let bass = track_id(&dispatcher, "Bass");
    let applied = call(
        &mut dispatcher,
        "yeban_apply_preset",
        json!({
            "trackId": bass,
            "presetId": DRUMS_FACTORY_PRESET_ID,
            "categories": ["instrument"],
            "autoMerge": true,
        }),
    );
    assert_eq!(applied["autoMerged"], true, "{applied}");
    assert!(
        applied["proposal"]["description"]
            .as_str()
            .is_some_and(|desc| desc.contains(DRUMS_FACTORY_PRESET_ID)),
        "{applied}"
    );
}

/// 部分缺失时，`yeban_list_presets` 与 `yeban_apply_preset` 告警同口径：
/// 报 `declared=2, present=1, missing=1, parseError=null`，且 `apply_preset` 附带缺样本告警。
#[test]
fn partial_missing_pack_in_library_root_matches_between_list_and_apply_warning() {
    let scratch = Scratch::new("lib-root-partial");
    let library_root = scratch.join("library");
    let home_dir = scratch.join("home");
    let outside_cwd = scratch.join("outside-cwd");
    std::fs::create_dir_all(&library_root).expect("建库根");
    std::fs::create_dir_all(&home_dir).expect("建临时 home");
    std::fs::create_dir_all(&outside_cwd).expect("建仓库外 cwd");

    write_sfz_fixture(
        &library_root.join("t2003839-partial/Programs/partial.sfz"),
        &["../Samples/present.wav"],
        &["../Samples/missing.wav"],
    );
    let (preset_id, _bytes) = write_user_preset(
        &home_dir,
        "01T2003839PARTIAL000000003",
        "assets/samples/t2003839-partial/Programs/partial.sfz",
    );

    let _sandbox = EnvSandbox::enter(&library_root, &home_dir, &outside_cwd);
    let mut dispatcher = dispatcher_with_project();

    let listed = call(
        &mut dispatcher,
        "yeban_list_presets",
        json!({"kind": "user"}),
    );
    let entry = listed["presets"]
        .as_array()
        .expect("presets 数组")
        .iter()
        .find(|item| item["id"].as_str() == Some(preset_id.as_str()))
        .unwrap_or_else(|| panic!("清单里必须找到 {preset_id}: {listed}"));
    assert_eq!(entry["sampleStatus"]["parseError"], Value::Null, "{entry}");
    assert_eq!(entry["sampleStatus"]["declaredSampleCount"], 2, "{entry}");
    assert_eq!(entry["sampleStatus"]["presentSampleCount"], 1, "{entry}");
    assert_eq!(entry["sampleStatus"]["missingSampleCount"], 1, "{entry}");
    assert_eq!(entry["requiresSamplePack"], true, "{entry}");

    let bass = track_id(&dispatcher, "Bass");
    let applied = call(
        &mut dispatcher,
        "yeban_apply_preset",
        json!({
            "trackId": bass,
            "presetId": preset_id,
            "categories": ["instrument"],
            "autoMerge": true,
        }),
    );
    assert_eq!(applied["autoMerged"], true, "{applied}");
    let warnings = applied["samplerWarnings"]
        .as_array()
        .expect("samplerWarnings 是数组");
    let aggregate: Vec<&Value> = warnings
        .iter()
        .filter(|warning| warning["sample"].is_null())
        .filter(|warning| {
            warning["detail"]
                .as_str()
                .is_some_and(|detail| detail.contains(&format!("preset `{preset_id}`")))
        })
        .collect();
    assert_eq!(
        aggregate.len(),
        1,
        "部分缺失时 apply_preset 必须点名一次: {warnings:?}"
    );
    let detail = aggregate[0]["detail"].as_str().expect("detail");
    assert!(detail.contains("missingSampleCount = 1"), "{detail}");
    assert!(detail.contains("presentSampleCount = 1"), "{detail}");
}

/// 响亮失败守卫：SFZ 在采样库根、仓库根、cwd 三档都找不到时，仍须响亮报 `parseError`、
/// 三个计数均为 `null`（绝不伪装成齐全或 missing=0），且 `apply_preset` 拒绝。
#[test]
fn missing_sfz_across_all_roots_still_reports_loud_parse_error() {
    let scratch = Scratch::new("lib-root-not-found");
    let library_root = scratch.join("library");
    let home_dir = scratch.join("home");
    let outside_cwd = scratch.join("outside-cwd");
    std::fs::create_dir_all(&library_root).expect("建库根");
    std::fs::create_dir_all(&home_dir).expect("建临时 home");
    std::fs::create_dir_all(&outside_cwd).expect("建仓库外 cwd");

    let (preset_id, _bytes) = write_user_preset(
        &home_dir,
        "01T2003839MISSING000000004",
        "assets/samples/nonexistent-pack-2003839/Programs/ghost.sfz",
    );

    let _sandbox = EnvSandbox::enter(&library_root, &home_dir, &outside_cwd);
    let mut dispatcher = dispatcher_with_project();

    let listed = call(
        &mut dispatcher,
        "yeban_list_presets",
        json!({"kind": "user"}),
    );
    let entry = listed["presets"]
        .as_array()
        .expect("presets 数组")
        .iter()
        .find(|item| item["id"].as_str() == Some(preset_id.as_str()))
        .unwrap_or_else(|| panic!("清单里必须找到 {preset_id}: {listed}"));
    let status = &entry["sampleStatus"];
    assert_eq!(status["declaredSampleCount"], Value::Null, "{entry}");
    assert_eq!(status["presentSampleCount"], Value::Null, "{entry}");
    assert_eq!(status["missingSampleCount"], Value::Null, "{entry}");
    assert!(
        status["parseError"]
            .as_str()
            .is_some_and(|err| err.contains("FileNotFound") || !err.is_empty()),
        "找不到 SFZ 时必须响亮报 parseError: {entry}"
    );
    assert_eq!(entry["requiresSamplePack"], true, "{entry}");

    let bass = track_id(&dispatcher, "Bass");
    let applied = call_any(
        &mut dispatcher,
        "yeban_apply_preset",
        json!({
            "trackId": bass,
            "presetId": preset_id,
            "categories": ["instrument"],
            "autoMerge": true,
        }),
    );
    assert_eq!(
        applied["status"], "error",
        "找不到 SFZ 必须拒绝套用: {applied}"
    );
    assert_eq!(
        applied["error"]["data"]["reason"], "presetSamplesMissing",
        "{applied}"
    );
    assert!(
        !applied["error"]["data"]["parseError"].is_null(),
        "拒绝回执必须带 parseError: {applied}"
    );
}
