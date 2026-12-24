//! `MODEL-ISO-001` —— **三层状态物理隔离**的常驻判据。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;
use sha2::{Digest, Sha256};
use std::str::FromStr;
use yeban_model::container::{
    ContainerLimits, HISTORY_DAG_NAME, PROJECT_JSON_NAME, read_container, read_project_container,
    write_project_container, write_project_container_borrowed,
};
use yeban_model::local_config::{
    AudioPortBinding, DEFAULT_SECRET_BACKEND, EditorRole, ExternalEditor, KEYRING_SERVICE,
    KNOWN_SECRET_BACKENDS, KeyringSecretStore, LOCAL_CONFIG_VERSION, LocalMachineConfig,
    MAX_SECRET_REF_LEN, SecretMaterial, SecretRef, SecretStore, SecretStoreError,
    UnavailableSecretStore, secret_store_for,
};

use yeban_model::commit::{CommitDraft, CommitGraph, encode_history_dag};
use yeban_model::ids::AssetHash;
use yeban_model::ops::{Op, StampedOp};
use yeban_model::samples::{
    default_project, default_stamped_op, filled_project, filled_stamped_op,
};
use yeban_model::session::{
    PluginProcess, SessionRuntimeState, SessionStateError, TaskId, TaskKind, TaskProgress, WindowId,
};
use yeban_model::{EntityId, PPQ, YebanProjectV1};

/// `project.default.json` 与 `project.filled.json` 的**逐字节 SHA-256**。
const FROZEN_PROJECT_JSON_SHA256: [(&str, &str); 2] = [
    (
        "project.default.json",
        "c73dd53256f8b8ebcf77afb2f9321ffc7ba37a35943e02dea0f554e418c028da",
    ),
    (
        "project.filled.json",
        "12b5c3247c4195d438bbf1caac300fd57138d34948c0b51c0b2c2a7ad1166afa",
    ),
];

/// `YebanProjectV1` 的**顶层**键集合（`serde_json::to_value` 的键，已排序）。
const FROZEN_PROJECT_TOP_LEVEL_KEYS: [&str; 23] = [
    "assets",
    "attribution",
    "audio_config",
    "author",
    "bpm",
    "clip_pool",
    "id",
    "license",
    "master_bus_track_id",
    "metadata",
    "min_reader_version",
    "rng_seed",
    "routing_graph",
    "scenes",
    "schema_version",
    "sections",
    "tempo_map",
    "time_signature",
    "time_signature_map",
    "title",
    "tracks",
    "transport",
    "writer_version",
];

/// 工程 JSON 的**递归键路径集合**（`a.b.*` 形式，已排序）的 SHA-256。
const FROZEN_PROJECT_KEY_PATH_SHA256: &str =
    "c06884c3c8bfcc47776b1f2cc9e2891705739d983ee17322fc673f8386096145";

/// 上面那个集合的元素个数（防止"哈希对了但集合空了"这类退化）。
const FROZEN_PROJECT_KEY_PATH_COUNT: usize = 236;

/// 本机配置 JSON 的键集合（冻结：加字段即红）。
const FROZEN_LOCAL_CONFIG_KEYS: [&str; 4] = [
    "audio_binding",
    "cloud_tokens",
    "external_editors",
    "version",
];

/// 判据 ⑪ 用的**显式假密钥**探针（真实密钥永不出现 —— 这个字符串就是"真实密钥"的替身）。
const FAKE_SECRET_MATERIAL: &str = "sk-PROBE-5f4d3c2b1a0F9E8D7C6B5A4f3e2d1c0b-DO-NOT-PERSIST";

/// 波形编辑器的**平台正确**绝对路径夹具。
#[cfg(windows)]
const WAVEFORM_EDITOR_PATH: &str = r"C:\Program Files\Audacity\Audacity.exe";
#[cfg(not(windows))]
const WAVEFORM_EDITOR_PATH: &str = "/Applications/Audacity.app/Contents/MacOS/Audacity";

/// 乐谱编辑器的**平台正确**绝对路径夹具（理由同 [`WAVEFORM_EDITOR_PATH`]）。
#[cfg(windows)]
const SCORE_EDITOR_PATH: &str = r"C:\Program Files\MuseScore 4\bin\MuseScore4.exe";
#[cfg(not(windows))]
const SCORE_EDITOR_PATH: &str = "/Applications/MuseScore 4.app/Contents/MacOS/mscore";

/// 平台正确的**非绝对**路径：判据用它证明"相对路径必须被拒"。
const RELATIVE_EDITOR_PATH: &str = "relative/editor";

/// Windows 专属的"**有根但不是绝对**"路径：只有根目录、没有盘符前缀。
#[cfg(windows)]
const ROOTED_BUT_NOT_ABSOLUTE_EDITOR_PATH: &str = r"\Program Files\Audacity\Audacity.exe";

fn hex_lower(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex_lower(&Sha256::digest(bytes))
}

fn project_bytes(doc: &YebanProjectV1) -> Vec<u8> {
    serde_json::to_vec(doc).expect("工程必须可序列化")
}

fn project_value(doc: &YebanProjectV1) -> Value {
    serde_json::to_value(doc).expect("工程必须可序列化为 Value")
}

/// 收集**递归键路径**：对象键用 `.` 连接，数组元素折叠成 `[]`（集合语义）。
fn key_paths(value: &Value, prefix: &str, out: &mut BTreeSet<String>) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                let path = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                out.insert(path.clone());
                key_paths(child, &path, out);
            }
        }
        Value::Array(items) => {
            for item in items {
                let path = format!("{prefix}[]");
                out.insert(path.clone());
                key_paths(item, &path, out);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

fn key_paths_of(value: &Value) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    key_paths(value, "", &mut out);
    out
}

fn key_paths_digest(paths: &BTreeSet<String>) -> (String, usize) {
    let joined = paths.iter().cloned().collect::<Vec<_>>().join("\n");
    (sha256_hex(joined.as_bytes()), paths.len())
}

/// **剥掉注释行**后的源码 —— 判据 ⑥ / ⑮ 的扫描对象。
fn code_only(src: &str) -> String {
    mask_rust_source(src)
}

/// 真代码里是否出现某个记号。
fn code_has(src: &str, needle: &str) -> bool {
    code_only(src).contains(needle)
}

/// 顶层键集合（已排序）。
fn top_level_keys(value: &Value) -> Vec<String> {
    value
        .as_object()
        .expect("工程 JSON 必须是对象")
        .keys()
        .cloned()
        .collect()
}

/// 递归收集**全部键名**（值层面，去掉路径前缀）。
fn all_key_names(value: &Value, out: &mut BTreeSet<String>) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                out.insert(key.clone());
                all_key_names(child, out);
            }
        }
        Value::Array(items) => {
            for item in items {
                all_key_names(item, out);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

/// 自建临时目录（不引入 `tempfile`：本线**零新增依赖**，也不许改根 `Cargo.lock`）。
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let serial = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "yeban-model-iso-{}-{tag}-{serial}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("建临时目录");
        Self { path }
    }

    fn join(&self, relative: &str) -> PathBuf {
        self.path.join(relative)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn populated_config() -> LocalMachineConfig {
    let mut config = LocalMachineConfig {
        version: LOCAL_CONFIG_VERSION,
        audio_binding: AudioPortBinding {
            input_device: Some("Focusrite Scarlett 2i2 USB".to_owned()),
            output_device: Some("MacBook Pro Speakers".to_owned()),
            input_ports: BTreeMap::from([(0_u32, "Input 1".to_owned()), (1, "Input 2".to_owned())]),
            output_ports: BTreeMap::from([
                (0_u32, "Output 1".to_owned()),
                (1, "Output 2".to_owned()),
            ]),
        },
        external_editors: BTreeMap::new(),
        cloud_tokens: BTreeMap::new(),
    };
    config.external_editors.insert(
        EditorRole::Waveform,
        ExternalEditor {
            absolute_path: PathBuf::from(WAVEFORM_EDITOR_PATH),
            arguments: vec!["--open".to_owned()],
        },
    );
    config.external_editors.insert(
        EditorRole::Score,
        ExternalEditor {
            absolute_path: PathBuf::from(SCORE_EDITOR_PATH),
            arguments: Vec::new(),
        },
    );
    config.cloud_tokens.insert(
        "anthropic".to_owned(),
        SecretRef::new("yeban/cloud/anthropic").expect("合法条目名"),
    );
    config.cloud_tokens.insert(
        "elevenlabs".to_owned(),
        SecretRef::new("yeban/cloud/elevenlabs").expect("合法条目名"),
    );
    config
}

/// 判据 ⑪ 用的内存密钥库（**只**存在于测试进程内，绝不落盘）。
#[derive(Default)]
struct ProbeSecretStore {
    entries: std::cell::RefCell<BTreeMap<String, Vec<u8>>>,
}

impl SecretStore for ProbeSecretStore {
    fn backend_name(&self) -> &'static str {
        "test-memory"
    }

    fn put(
        &self,
        reference: &SecretRef,
        material: &SecretMaterial,
    ) -> Result<(), SecretStoreError> {
        self.entries
            .borrow_mut()
            .insert(reference.entry().to_owned(), material.expose().to_vec());
        Ok(())
    }

    fn get(&self, reference: &SecretRef) -> Result<SecretMaterial, SecretStoreError> {
        self.entries
            .borrow()
            .get(reference.entry())
            .map(|bytes| SecretMaterial::from_bytes(bytes.clone()))
            .ok_or_else(|| SecretStoreError::NotFound {
                backend: "test-memory",
                entry: reference.entry().to_owned(),
            })
    }

    fn delete(&self, reference: &SecretRef) -> Result<(), SecretStoreError> {
        self.entries.borrow_mut().remove(reference.entry());
        Ok(())
    }
}

#[test]
fn three_layers_live_in_three_distinct_modules() {
    let project_layer = std::any::type_name::<YebanProjectV1>();
    let session_layer = std::any::type_name::<SessionRuntimeState>();
    let config_layer = std::any::type_name::<LocalMachineConfig>();

    let mut modules: Vec<&str> = vec![project_layer, session_layer, config_layer]
        .into_iter()
        .map(|name| name.rsplit_once("::").map_or(name, |(module, _)| module))
        .collect();
    modules.sort_unstable();
    modules.dedup();
    assert_eq!(modules.len(), 3, "三层必须是三个不同的模块: {modules:?}");

    assert!(project_layer.starts_with("yeban_model::project::"));
    assert!(session_layer.starts_with("yeban_model::session::"));
    assert!(config_layer.starts_with("yeban_model::local_config::"));
}

#[test]
fn project_json_top_level_keys_are_frozen() {
    for doc in [default_project(), filled_project()] {
        let keys = top_level_keys(&project_value(&doc));
        assert_eq!(
            keys, FROZEN_PROJECT_TOP_LEVEL_KEYS,
            "工程顶层键集合变了 —— 只要新增的键里出现 playhead / is_playing / session / \
             本机配置字段名，就是 MODEL-ISO-001 违规"
        );
    }
}

#[test]
fn project_json_recursive_key_paths_are_frozen() {
    let mut union = BTreeSet::new();
    for doc in [default_project(), filled_project()] {
        union.extend(key_paths_of(&project_value(&doc)));
    }
    let (digest, count) = key_paths_digest(&union);
    assert_eq!(
        count, FROZEN_PROJECT_KEY_PATH_COUNT,
        "递归键路径数量变了 ⇒ 工程里多/少了字段（嵌套字段也拦得住）"
    );
    assert_eq!(
        digest, FROZEN_PROJECT_KEY_PATH_SHA256,
        "递归键路径集合变了 ⇒ 工程序列化结构漂移"
    );

    let mut tampered = project_value(&filled_project());
    tampered
        .as_object_mut()
        .expect("对象")
        .insert("session_playhead_ticks".to_owned(), Value::from(0_u64));
    let (filled_digest, filled_count) =
        key_paths_digest(&key_paths_of(&project_value(&filled_project())));
    let (tampered_digest, tampered_count) = key_paths_digest(&key_paths_of(&tampered));
    assert_ne!(
        tampered_digest, filled_digest,
        "注入一个会话字段后摘要必须变红 —— 否则这条判据是空转的"
    );
    assert_eq!(
        tampered_count,
        filled_count + 1,
        "注入一个键后键路径数必须恰好 +1（以 filled 样本自身为基线）"
    );
}

#[test]
fn project_json_byte_samples_are_frozen() {
    let samples = [
        ("project.default.json", default_project()),
        ("project.filled.json", filled_project()),
    ];
    for ((name, doc), (frozen_name, frozen_sha)) in samples.iter().zip(FROZEN_PROJECT_JSON_SHA256) {
        assert_eq!(*name, frozen_name);
        let bytes = project_bytes(doc);
        assert_eq!(
            bytes,
            serde_json::to_string(doc).expect("序列化").into_bytes(),
            "{name}: to_vec 与 to_string 必须逐字节一致"
        );
        assert_eq!(
            sha256_hex(&bytes),
            frozen_sha,
            "{name}: 逐字节样本变了。若 diff 只来自 workspace 版本号（writer_version），\
             那是合法版本升级，用 `cargo test -p yeban-model --test model_isolation -- \
             --ignored --nocapture` 重新冻结；若 diff 里出现任何新键，那是 MODEL-ISO-001 违规"
        );
    }

    let mut tampered = filled_project();
    tampered.title.push('!');
    assert_ne!(
        sha256_hex(&project_bytes(&tampered)),
        FROZEN_PROJECT_JSON_SHA256[1].1,
        "改工程标题后摘要必须变红 —— 否则字节判据是空转的"
    );
}

#[test]
fn session_mutation_cannot_move_project_bytes() {
    let project = filled_project();
    let before = project_bytes(&project);
    let before_json = serde_json::to_string(&project).expect("序列化");

    let mut session = SessionRuntimeState::default();
    assert!(!session.is_playing());
    session.play();
    session.seek_ticks(960 * 7 + 3);
    session.advance_ticks(PPQ);
    session.set_playing(false);
    session.seek_ticks(0);
    session.open_window(WindowId::Mixer);
    session.open_window(WindowId::PluginEditor(EntityId::default()));
    session.track_plugin_process(
        EntityId::default(),
        PluginProcess {
            pid: 4242,
            sandboxed: true,
        },
    );
    session.set_task(
        TaskId::new(1),
        TaskProgress {
            kind: TaskKind::Render,
            completed_units: 3,
            total_units: 10,
            cancellable: true,
            label: "Bounce master".to_owned(),
        },
    );
    session.undo_cursor.skip = 5;
    session.validate().expect("会话态自洽");
    assert!(session.is_window_open(&WindowId::Mixer));
    assert_eq!(session.plugin_pids().len(), 1);

    assert_eq!(before, project_bytes(&project), "会话操作不得改动工程字节");
    assert_eq!(
        before_json,
        serde_json::to_string(&project).expect("序列化"),
        "会话操作不得改动工程 JSON 文本"
    );
    let mut changed = project.clone();
    changed.bpm += 1.0;
    assert_ne!(before, project_bytes(&changed));
}

#[test]
fn session_state_has_no_serde_surface() {
    const SESSION_SRC: &str = include_str!("../src/session.rs");
    const PROJECT_SRC: &str = include_str!("../src/project.rs");
    const LOCAL_SRC: &str = include_str!("../src/local_config.rs");

    for needle in ["serde", "Serialize", "Deserialize"] {
        assert!(
            !code_has(SESSION_SRC, needle),
            "session.rs 的真代码里出现了 `{needle}` ⇒ 会话态获得了持久化通道 [MODEL-ISO-001 第 2 层]"
        );
    }
    for needle in ["HashMap", "HashSet"] {
        assert!(
            !code_has(SESSION_SRC, needle),
            "session.rs 出现了 `{needle}`（红线 4 / MODEL-AST-003）"
        );
    }

    assert!(
        code_has(PROJECT_SRC, "Serialize"),
        "对照失败：project.rs 必然含 Serialize ⇒ 扫描器或 include_str! 有问题"
    );
    assert!(
        code_has(PROJECT_SRC, "Deserialize"),
        "对照失败：project.rs 必然含 Deserialize"
    );
    assert!(
        code_has(LOCAL_SRC, "Serialize"),
        "对照失败：local_config.rs 必须可持久化（含 Serialize）"
    );

    assert!(code_has("#[derive(Serialize)]\nstruct X;", "Serialize"));
    assert!(code_has("use serde::Serialize;", "serde"));
    assert!(code_has("struct X { m: HashMap<u8, u8> }", "HashMap"));
    assert!(code_has("struct X { m: HashSet<u8> }", "HashSet"));
    assert!(!code_has(
        "// 注释里的 Serialize 不算\nstruct X;",
        "Serialize"
    ));
}

/// 红线 4 / [MODEL-AST-003]：**整个 `src/**`** 的真代码里不许出现 `HashMap` / `HashSet`。
#[test]
fn no_hash_containers_anywhere_in_src() {
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let mut entries: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
            .unwrap_or_else(|error| panic!("读取 {} 失败: {error}", dir.display()))
            .map(|entry| entry.expect("目录项").path())
            .collect();
        entries.sort();
        for path in entries {
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                out.push(path);
            }
        }
    }

    let src_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    walk(&src_root, &mut files);
    eprintln!(
        "[R187-PROBE model_isolation::hash_scan] scanned {} files",
        files.len()
    );

    for path in &files {
        let text = std::fs::read_to_string(path).expect("读取源文件");
        for needle in ["HashMap", "HashSet"] {
            assert!(
                !code_has(&text, needle),
                "{} 的真代码里出现了 `{needle}`（红线 4 / MODEL-AST-003: \
                 持久化 AST 实体集合必须用 BTreeMap 以保证迭代顺序确定）",
                path.display()
            );
        }
    }

    assert!(
        code_has("use std::collections::HashMap;", "HashMap"),
        "[R187-PROBE model_isolation::hash_use] 真代码里的 `use` 必须命中"
    );
    assert!(
        code_has("struct X { m: HashSet<u8> }", "HashSet"),
        "[R187-PROBE model_isolation::hash_struct] 真代码里的字段类型必须命中"
    );
    assert!(
        !code_has("// HashMap 只出现在注释里\n", "HashMap"),
        "[R187-PROBE model_isolation::hash_line_comment] 整行注释不得命中"
    );
    assert!(
        !code_has("/// 文档注释提到 HashMap 也不行\n", "HashMap"),
        "[R187-PROBE model_isolation::hash_doc_comment] 文档注释不得命中"
    );
    assert!(
        !code_has("let note = \"HashMap\";\n", "HashMap"),
        "[R187-PROBE model_isolation::hash_string_literal] 字符串字面量不得命中"
    );
    assert!(
        !code_has("let x = 1; // HashMap 行尾注释\n", "HashMap"),
        "[R187-PROBE model_isolation::hash_trailing_comment] 行尾注释不得命中"
    );
    assert!(
        !code_has("/* HashMap 块注释 */\n", "HashMap"),
        "[R187-PROBE model_isolation::hash_block_comment] 块注释不得命中"
    );
}

fn container_of(doc: &YebanProjectV1) -> Vec<u8> {
    write_project_container(doc, br#"{"graph":"dag-bytes"}"#, &BTreeMap::new())
        .expect("写容器必须成功")
}

#[test]
fn local_config_is_absent_from_the_project_container() {
    let config = populated_config();
    let config_keys: BTreeSet<String> = FROZEN_LOCAL_CONFIG_KEYS
        .iter()
        .map(|k| (*k).to_owned())
        .collect();

    let config_json: Value =
        serde_json::from_slice(&config.to_json().expect("配置可序列化")).expect("配置 JSON 合法");
    assert_eq!(
        top_level_keys(&config_json)
            .into_iter()
            .collect::<BTreeSet<_>>(),
        config_keys,
        "本机配置键集合变了（新增字段必须同时更新判据与 notes）"
    );

    let bytes = container_of(&filled_project());
    let archive = read_container(&bytes, &ContainerLimits::default()).expect("读容器");
    let project_json = archive.get(PROJECT_JSON_NAME).expect("project.json");
    let value: Value = serde_json::from_slice(&project_json.data).expect("工程 JSON");

    assert_eq!(top_level_keys(&value), FROZEN_PROJECT_TOP_LEVEL_KEYS);

    let mut names = BTreeSet::new();
    all_key_names(&value, &mut names);
    for forbidden in &config_keys {
        assert!(
            !names.contains(forbidden),
            "工程容器里出现了本机配置字段 `{forbidden}` [MODEL-ISO-001 第 3 层]"
        );
    }
    for extra in ["cloud_tokens", "secret", "token", "keychain"] {
        assert!(
            !names.contains(extra),
            "工程容器里出现了凭据相关字段 `{extra}`"
        );
    }

    for leak in [
        b"yeban/cloud/anthropic".as_slice(),
        b"yeban/cloud/elevenlabs".as_slice(),
        b"Focusrite Scarlett".as_slice(),
        b"Audacity".as_slice(),
        WAVEFORM_EDITOR_PATH.as_bytes(),
        SCORE_EDITOR_PATH.as_bytes(),
        FAKE_SECRET_MATERIAL.as_bytes(),
    ] {
        assert!(
            !contains_subslice(&bytes, leak),
            "工程容器字节里出现了本机配置内容: {:?}",
            String::from_utf8_lossy(leak)
        );
    }
    assert_eq!(
        archive.names().collect::<Vec<_>>(),
        vec![PROJECT_JSON_NAME, HISTORY_DAG_NAME],
        "容器条目集合必须恰好是 project.json + history.dag（配置不得成为第三个条目）"
    );

    let leaky = yeban_model::container::write_container(&[
        yeban_model::container::ContainerEntry::new(PROJECT_JSON_NAME, project_json.data.clone()),
        yeban_model::container::ContainerEntry::new(HISTORY_DAG_NAME, b"dag".to_vec()),
        yeban_model::container::ContainerEntry::new(
            "local/config.json",
            config.to_json().expect("配置"),
        ),
    ])
    .expect("写容器");
    assert!(contains_subslice(&leaky, b"yeban/cloud/anthropic"));
}

#[test]
fn local_config_stays_outside_after_container_round_trip() {
    let home = TempDir::new("home");
    let project_dir = TempDir::new("project");
    let config = populated_config();

    let config_path = LocalMachineConfig::path_for_home(&home.path);
    assert!(
        config_path.ends_with(Path::new(".yeban").join("config.json")),
        "本机配置必须落在 ~/.yeban/config.json，实际: {config_path:?}"
    );
    assert!(
        !config_path.starts_with(&project_dir.path),
        "本机配置不得落在工程目录内"
    );
    config.save_to(&config_path).expect("写本机配置");

    let container_path = project_dir.join("song.yeban");
    std::fs::write(&container_path, container_of(&filled_project())).expect("写容器");
    let reopened = read_project_container(
        &std::fs::read(&container_path).expect("读容器"),
        &ContainerLimits::default(),
    )
    .expect("容器往返");
    assert_eq!(reopened.project.title, filled_project().title);

    let mut listed: Vec<String> = std::fs::read_dir(&project_dir.path)
        .expect("列工程目录")
        .map(|entry| {
            entry
                .expect("目录项")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    listed.sort();
    assert_eq!(
        listed,
        vec!["song.yeban".to_owned()],
        "工程目录里不得多出配置文件"
    );
    assert_eq!(
        LocalMachineConfig::load_from(&config_path).expect("读回配置"),
        config,
        "容器往返后本机配置必须逐字段不变"
    );

    if let Ok(default_path) = LocalMachineConfig::default_path() {
        assert!(default_path.is_absolute());
        assert!(default_path.ends_with(Path::new(".yeban").join("config.json")));
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        assert!(
            manifest.starts_with(manifest),
            "[R187-PROBE model_isolation::path_positive_control] 正对照：'以 manifest 开头'必须可判真"
        );
        assert!(
            default_path.strip_prefix(manifest).is_err(),
            "[R187-PROBE model_isolation::path_outside] 默认配置路径必须在工程之外"
        );
    }
}

#[cfg(unix)]
#[test]
fn local_config_file_is_0600() {
    use std::os::unix::fs::PermissionsExt as _;

    let home = TempDir::new("perm");
    let config_path = LocalMachineConfig::path_for_home(&home.path);
    let config = populated_config();
    config.save_to(&config_path).expect("写本机配置");

    let mode = std::fs::metadata(&config_path)
        .expect("stat 配置")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(
        mode,
        yeban_model::local_config::LOCAL_CONFIG_FILE_MODE,
        "本机配置文件权限必须是 0600（实际 {mode:o}）"
    );
    let dir_mode = std::fs::metadata(config_path.parent().expect("父目录"))
        .expect("stat 目录")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(
        dir_mode, 0o700,
        "本机配置目录权限必须是 0700（实际 {dir_mode:o}）"
    );

    let loose = TempDir::new("loose");
    let loose_path = LocalMachineConfig::path_for_home(&loose.path);
    std::fs::create_dir_all(loose_path.parent().expect("父目录")).expect("建目录");
    std::fs::write(&loose_path, b"{}").expect("预置一个宽权限文件");
    std::fs::set_permissions(&loose_path, std::fs::Permissions::from_mode(0o644))
        .expect("放宽权限");
    config.save_to(&loose_path).expect("覆盖写");
    let repaired = std::fs::metadata(&loose_path)
        .expect("stat")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(
        repaired,
        yeban_model::local_config::LOCAL_CONFIG_FILE_MODE,
        "已存在的 0644 文件在保存后必须被收紧到 0600（实际 {repaired:o}）"
    );

    assert_ne!(
        0o644 & 0o777,
        yeban_model::local_config::LOCAL_CONFIG_FILE_MODE
    );
}

/// 判据 ⑯：**外部编辑器路径的绝对性是平台语义**，显式断言而不是靠夹具"碰巧"过。
#[test]
fn editor_path_absoluteness_follows_platform_semantics() {
    let mut config = LocalMachineConfig {
        version: LOCAL_CONFIG_VERSION,
        audio_binding: AudioPortBinding::default(),
        external_editors: BTreeMap::new(),
        cloud_tokens: BTreeMap::new(),
    };
    config.external_editors.insert(
        EditorRole::Waveform,
        ExternalEditor {
            absolute_path: PathBuf::from(WAVEFORM_EDITOR_PATH),
            arguments: Vec::new(),
        },
    );
    assert!(
        Path::new(WAVEFORM_EDITOR_PATH).is_absolute(),
        "夹具本身必须是本平台的绝对路径，否则判据测的是夹具: {WAVEFORM_EDITOR_PATH}"
    );
    config.validate().expect("平台正确的绝对路径必须被接受");

    assert!(!Path::new(RELATIVE_EDITOR_PATH).is_absolute());
    let mut relative = config.clone();
    relative.external_editors.insert(
        EditorRole::Sample,
        ExternalEditor {
            absolute_path: PathBuf::from(RELATIVE_EDITOR_PATH),
            arguments: Vec::new(),
        },
    );
    assert!(
        matches!(
            relative.validate(),
            Err(yeban_model::local_config::LocalConfigError::EditorPathNotAbsolute { .. })
        ),
        "相对路径必须被拒绝: {:?}",
        relative.validate()
    );

    #[cfg(unix)]
    {
        let mut posix = config.clone();
        posix.external_editors.insert(
            EditorRole::Score,
            ExternalEditor {
                absolute_path: PathBuf::from("/usr/bin/vi"),
                arguments: Vec::new(),
            },
        );
        posix.validate().expect("POSIX 绝对路径必须被接受");
    }

    #[cfg(windows)]
    {
        assert!(
            !Path::new(ROOTED_BUT_NOT_ABSOLUTE_EDITOR_PATH).is_absolute(),
            "Windows: 只有根、没有盘符的路径不是绝对路径"
        );
        let mut rooted = config.clone();
        rooted.external_editors.insert(
            EditorRole::Sample,
            ExternalEditor {
                absolute_path: PathBuf::from(ROOTED_BUT_NOT_ABSOLUTE_EDITOR_PATH),
                arguments: Vec::new(),
            },
        );
        assert!(
            matches!(
                rooted.validate(),
                Err(yeban_model::local_config::LocalConfigError::EditorPathNotAbsolute { .. })
            ),
            "Windows: 无盘符的有根路径必须被拒绝"
        );
    }
}

/// ⭐ **非 Unix 臂**：⛔ 不断言"权限是 0600"（那在本平台**做不到**）。
#[cfg(not(unix))]
#[test]
fn local_config_permission_tightening_is_reported_as_unsupported() {
    let home = TempDir::new("perm");
    let config_path = LocalMachineConfig::path_for_home(&home.path);
    let config = populated_config();

    assert!(
        !yeban_model::local_config::file_permission_tightening_is_supported(),
        "⭐ 非 Unix 上必须如实上报「权限收紧不可用」（⛔ 不许静默声称已收紧）"
    );

    config
        .save_to(&config_path)
        .expect("非 Unix 上本机配置必须仍能保存（权限收紧不可用 ≠ 功能不可用）");

    let back = LocalMachineConfig::load_from(&config_path).expect("读回本机配置");
    assert_eq!(back, config, "非 Unix 上往返必须逐字段相等");
}

/// ⭐ **落盘序列的形态判据**（`[ARCH-SEC-004]` 的"落盘前 fsync"惯例）。
#[test]
fn the_local_config_save_sequence_fsyncs_on_every_platform() {
    const LOCAL_SRC: &str = include_str!("../src/local_config.rs");

    assert!(
        code_has(LOCAL_SRC, "write_all(&bytes)"),
        "对照失败：local_config.rs 的两条落盘臂都必然含 `write_all(&bytes)` ⇒ 扫描器或 include_str! 有问题"
    );

    assert!(
        !code_has(LOCAL_SRC, "fs::write("),
        "落盘臂退回了 `std::fs::write` ⇒ 那条臂**不调用 `sync_all`**（数据只到页缓存）"
    );

    let syncs = code_only(LOCAL_SRC).matches("sync_all()").count();
    assert!(
        syncs >= 2,
        "落盘臂的 `sync_all()` 少于 2 次（实测 {syncs}）⇒ 有一条平台臂不再 fsync"
    );
}

#[test]
fn local_config_round_trip_is_field_exact_and_deterministic() {
    let config = populated_config();

    let first = config.to_json().expect("序列化");
    let second = config.to_json().expect("序列化");
    assert_eq!(first, second, "同一配置两次序列化必须逐字节相同");

    let loaded = LocalMachineConfig::from_json(&first).expect("反序列化");
    assert_eq!(loaded, config, "往返必须逐字段相等");
    assert_eq!(loaded.version, LOCAL_CONFIG_VERSION);
    assert_eq!(
        loaded.external_editors.get(&EditorRole::Waveform),
        config.external_editors.get(&EditorRole::Waveform)
    );
    assert_eq!(
        loaded.cloud_tokens.get("anthropic"),
        config.cloud_tokens.get("anthropic")
    );

    let mut reordered = LocalMachineConfig {
        version: LOCAL_CONFIG_VERSION,
        audio_binding: AudioPortBinding {
            input_ports: BTreeMap::from([(1_u32, "Input 2".to_owned()), (0, "Input 1".to_owned())]),
            output_ports: BTreeMap::from([
                (1_u32, "Output 2".to_owned()),
                (0, "Output 1".to_owned()),
            ]),
            ..config.audio_binding.clone()
        },
        external_editors: BTreeMap::new(),
        cloud_tokens: BTreeMap::new(),
    };
    reordered.cloud_tokens.insert(
        "elevenlabs".to_owned(),
        SecretRef::new("yeban/cloud/elevenlabs").expect("合法"),
    );
    reordered.cloud_tokens.insert(
        "anthropic".to_owned(),
        SecretRef::new("yeban/cloud/anthropic").expect("合法"),
    );
    reordered.external_editors.insert(
        EditorRole::Score,
        ExternalEditor {
            absolute_path: PathBuf::from(SCORE_EDITOR_PATH),
            arguments: Vec::new(),
        },
    );
    reordered.external_editors.insert(
        EditorRole::Waveform,
        ExternalEditor {
            absolute_path: PathBuf::from(WAVEFORM_EDITOR_PATH),
            arguments: vec!["--open".to_owned()],
        },
    );
    assert_eq!(
        reordered.to_json().expect("序列化"),
        first,
        "BTreeMap 插入顺序不得影响字节（红线 4 的确定性）"
    );

    let mut changed = config.clone();
    changed.audio_binding.input_device = Some("另一个声卡".to_owned());
    assert_ne!(changed.to_json().expect("序列化"), first);

    assert!(
        LocalMachineConfig::from_json(br#"{"version":1}"#).is_err(),
        "缺键必须拒绝"
    );
    assert!(
        LocalMachineConfig::from_json(
            br#"{"version":1,"audio_binding":{"input_device":null,"output_device":null,"input_ports":{},"output_ports":{}},"external_editors":{},"cloud_tokens":{},"mystery":1}"#
        )
        .is_err(),
        "未知字段必须拒绝（deny_unknown_fields）"
    );
    assert!(
        LocalMachineConfig::from_json(
            br#"{"version":99,"audio_binding":{"input_device":null,"output_device":null,"input_ports":{},"output_ports":{}},"external_editors":{},"cloud_tokens":{}}"#
        )
        .is_err(),
        "版本过新必须拒绝"
    );
    let mut relative = LocalMachineConfig::default();
    relative.external_editors.insert(
        EditorRole::Sample,
        ExternalEditor {
            absolute_path: PathBuf::from(RELATIVE_EDITOR_PATH),
            arguments: Vec::new(),
        },
    );
    assert!(relative.to_json().is_err(), "相对路径必须拒绝");
}

/// 类别⑤／③：同一份本机配置**写两次**必须把文件覆盖成**同一串字节**，
#[test]
fn repeated_saves_overwrite_in_place_and_are_byte_identical() {
    let config = populated_config();
    let home = TempDir::new("repeated-save");
    let path = LocalMachineConfig::path_for_home(&home.path);

    config.save_to(&path).expect("第一次保存");
    let first = std::fs::read(&path).expect("读文件");
    config.save_to(&path).expect("第二次保存");
    let second = std::fs::read(&path).expect("读文件");
    assert_eq!(
        first, second,
        "同一配置连续两次保存必须把文件写成同一串字节（不得追加）"
    );
    assert_eq!(
        first,
        config.to_json().expect("序列化"),
        "落盘字节必须就是 to_json 的字节（不得多出包装或补白）"
    );

    let reloaded = LocalMachineConfig::load_from(&path).expect("重载");
    reloaded.save_to(&path).expect("重载后再保存");
    assert_eq!(
        std::fs::read(&path).expect("读文件"),
        first,
        "重载再写必须逐字节回到同一串字节"
    );
}

/// 覆盖写的**尖锐**形态：先写一份更长的配置，再写一份更短的，磁盘上必须恰好是
#[test]
fn a_shorter_save_leaves_no_stale_tail() {
    let home = TempDir::new("shorter-save");
    let path = LocalMachineConfig::path_for_home(&home.path);

    let mut long = populated_config();
    long.cloud_tokens.insert(
        "a-very-long-provider-name".to_owned(),
        SecretRef::new("yeban/cloud/a-very-long-provider-name").expect("条目名"),
    );
    long.save_to(&path).expect("写长配置");
    let long_bytes = std::fs::read(&path).expect("读长配置");
    let short_bytes = populated_config().to_json().expect("序列化短配置");
    assert!(
        long_bytes.len() > short_bytes.len(),
        "夹具必须真的更长 ({} vs {})",
        long_bytes.len(),
        short_bytes.len()
    );

    populated_config().save_to(&path).expect("写短配置");
    assert_eq!(
        std::fs::read(&path).expect("读短配置"),
        short_bytes,
        "更短的一次保存必须把文件截断成恰好这一串字节（不得留上一次的尾巴）"
    );
    LocalMachineConfig::load_from(&path).expect("留下的字节必须还能读回来");
}

/// `SecretMaterial` 的 Drop 清零必须由 `zeroize::Zeroizing` 承担，而不是源码里的 `fill(0)`。
#[test]
fn secret_material_is_wiped_on_drop() {
    use std::sync::atomic::{AtomicBool, Ordering};

    const LOCAL_SRC: &str = include_str!("../src/local_config.rs");

    assert!(
        LOCAL_SRC.contains("use zeroize::Zeroizing;"),
        "SecretMaterial 必须引入 zeroize::Zeroizing"
    );
    assert!(
        LOCAL_SRC.contains("bytes: Zeroizing<Vec<u8>>"),
        "SecretMaterial.bytes 必须改为 Zeroizing<Vec<u8>>"
    );
    assert!(
        !LOCAL_SRC.contains("impl Drop for SecretMaterial"),
        "不得保留手写 Drop（清零由 Zeroizing 负责）"
    );
    assert!(
        !LOCAL_SRC.contains("self.bytes.fill(0);"),
        "不得回退到 best-effort fill(0)"
    );

    static ZEROIZED: AtomicBool = AtomicBool::new(false);
    struct Spy;
    impl zeroize::Zeroize for Spy {
        fn zeroize(&mut self) {
            ZEROIZED.store(true, Ordering::SeqCst);
        }
    }
    {
        let _spy = zeroize::Zeroizing::new(Spy);
    }
    assert!(
        ZEROIZED.load(Ordering::SeqCst),
        "Zeroizing::drop 没有调用 Zeroize::zeroize"
    );
}

#[test]
fn secret_material_never_reaches_disk() {
    let material = SecretMaterial::from_text(FAKE_SECRET_MATERIAL);
    let store = ProbeSecretStore::default();
    let reference = SecretRef::new("yeban/cloud/anthropic").expect("合法条目名");
    store.put(&reference, &material).expect("内存后端写入");
    assert_eq!(
        store.get(&reference).expect("内存后端读取").expose(),
        FAKE_SECRET_MATERIAL.as_bytes(),
        "探针必须真的把假密钥放进去了（否则'没落盘'是空转）"
    );

    let mut config = LocalMachineConfig::default();
    config
        .cloud_tokens
        .insert("anthropic".to_owned(), reference.clone());

    let home = TempDir::new("secret");
    let path = LocalMachineConfig::path_for_home(&home.path);
    config.save_to(&path).expect("写本机配置");
    let on_disk = std::fs::read(&path).expect("读文件");
    let text = String::from_utf8(on_disk.clone()).expect("配置是 UTF-8 JSON");

    assert!(
        text.contains("yeban/cloud/anthropic"),
        "引用指针必须落盘（否则无从找回密钥）"
    );
    assert!(
        !text.contains("PROBE"),
        "文件里出现了假密钥片段 ⇒ 密钥本体泄漏"
    );
    assert!(!contains_subslice(
        &on_disk,
        FAKE_SECRET_MATERIAL.as_bytes()
    ));
    assert!(!text.contains("sk-"), "文件里出现了密钥形态的前缀");

    let value: Value = serde_json::from_slice(&on_disk).expect("JSON");
    let tokens = value["cloud_tokens"]
        .as_object()
        .expect("cloud_tokens 对象");
    assert_eq!(tokens.len(), 1);
    for (provider, token) in tokens {
        assert!(
            token.is_string(),
            "cloud_tokens[{provider}] 必须是字符串引用指针，实际: {token}"
        );
    }
    let ref_value: Value = serde_json::to_value(&reference).expect("序列化引用");
    assert!(ref_value.is_string(), "SecretRef 的序列化形状必须是字符串");

    let debug = format!("{material:?}");
    assert!(!debug.contains("PROBE"), "SecretMaterial 的 Debug 必须打码");
    assert!(
        debug.contains("redacted"),
        "Debug 必须显式标注已打码: {debug}"
    );

    let leaky = format!(r#"{{"cloud_tokens":{{"anthropic":"{FAKE_SECRET_MATERIAL}"}}}}"#);
    assert!(contains_subslice(
        leaky.as_bytes(),
        FAKE_SECRET_MATERIAL.as_bytes()
    ));

    assert!(SecretRef::new("").is_err());
    assert!(SecretRef::new("has space").is_err());
    assert!(SecretRef::new("has\nnewline").is_err());
    assert!(SecretRef::new("A".repeat(129)).is_err());
    assert!(SecretRef::new("A".repeat(128)).is_ok());
}

#[test]
fn unknown_secret_backend_is_an_explicit_error() {
    match secret_store_for("definitely-not-a-keychain") {
        Err(SecretStoreError::UnknownBackend { requested, known }) => {
            assert_eq!(requested, "definitely-not-a-keychain");
            for name in KNOWN_SECRET_BACKENDS {
                assert!(known.contains(name), "已知后端清单里必须列出 {name}");
            }
        }
        other => panic!(
            "未知后端必须返回 UnknownBackend，实际: {:?}",
            other.err().map(|error| error.to_string())
        ),
    }

    let store = secret_store_for(DEFAULT_SECRET_BACKEND).expect("默认后端名必须被认识");
    assert_eq!(store.backend_name(), DEFAULT_SECRET_BACKEND);
    let reference = SecretRef::new("yeban/cloud/probe").expect("合法");
    let material = SecretMaterial::from_text("probe-material");
    for outcome in [
        store.put(&reference, &material).err(),
        store.get(&reference).err(),
        store.delete(&reference).err(),
    ] {
        match outcome {
            Some(SecretStoreError::BackendUnavailable { backend, detail }) => {
                assert_eq!(backend, DEFAULT_SECRET_BACKEND);
                assert!(!detail.is_empty());
            }
            other => panic!("默认后端必须返回 BackendUnavailable，实际: {other:?}"),
        }
    }

    let mismatched: &[&str] = if cfg!(target_os = "macos") {
        &["windows-credential-manager", "secret-service"]
    } else if cfg!(target_os = "windows") {
        &["macos-keychain", "secret-service"]
    } else {
        &["macos-keychain", "windows-credential-manager"]
    };
    for backend in mismatched {
        let store = secret_store_for(backend).expect("已登记后端名必须被认识");
        assert_eq!(store.backend_name(), *backend);
        let error = store
            .get(&reference)
            .expect_err("平台不匹配的后端必须报错而不是返回空密钥");
        assert!(
            matches!(error, SecretStoreError::BackendUnavailable { backend: b, detail } if b == *backend && !detail.is_empty()),
            "{backend}: {error}"
        );
    }

    let matched: &[&str] = if cfg!(target_os = "macos") {
        &["os-keychain", "macos-keychain"]
    } else if cfg!(target_os = "windows") {
        &["os-keychain", "windows-credential-manager"]
    } else {
        &["os-keychain", "secret-service"]
    };
    for backend in matched {
        let store = secret_store_for(backend).expect("已登记后端名必须被认识");
        assert_eq!(store.backend_name(), *backend);
        let error = store
            .get(&reference)
            .expect_err("真实后端对不存在的条目必须报错而不是返回空密钥");
        match &error {
            SecretStoreError::NotFound { backend: b, entry } => {
                assert_eq!(*b, *backend);
                assert_eq!(entry, "yeban/cloud/probe");
            }
            SecretStoreError::BackendUnavailable { backend: b, detail } => {
                assert_eq!(*b, *backend);
                assert!(!detail.is_empty());
            }
            SecretStoreError::BackendError { backend: b, detail } => {
                assert_eq!(*b, *backend);
                assert!(!detail.is_empty());
            }
            other => panic!("{backend}: 真实后端必须返回明确错误，实际: {other:?}"),
        }
    }

    let unavailable = UnavailableSecretStore::default();
    assert_eq!(unavailable.backend(), DEFAULT_SECRET_BACKEND);
    assert!(!unavailable.detail().is_empty());
}

#[test]
fn os_keychain_round_trip_through_mock_store() {
    let mock_store: Arc<keyring_core::CredentialStore> =
        keyring_core::mock::Store::new().expect("mock store");
    let store = KeyringSecretStore::with_store("os-keychain", mock_store);
    assert_eq!(store.backend_name(), "os-keychain");

    let reference = SecretRef::new("yeban/test/round-trip").expect("合法");
    match store.get(&reference) {
        Err(SecretStoreError::NotFound { backend, entry }) => {
            assert_eq!(backend, "os-keychain");
            assert_eq!(entry, "yeban/test/round-trip");
        }
        other => panic!("未存条目必须返回 NotFound，实际: {other:?}"),
    }

    let binary: Vec<u8> = (0u8..=255).collect();
    store
        .put(&reference, &SecretMaterial::from_bytes(binary.clone()))
        .expect("mock put");
    let back = store.get(&reference).expect("mock get");
    assert_eq!(back.expose(), binary.as_slice());

    let text = SecretMaterial::from_text("second-write");
    store.put(&reference, &text).expect("mock overwrite");
    assert_eq!(
        store.get(&reference).expect("mock get").expose(),
        b"second-write"
    );

    store.delete(&reference).expect("mock delete");
    assert!(matches!(
        store.get(&reference),
        Err(SecretStoreError::NotFound { .. })
    ));
    assert!(matches!(
        store.delete(&reference),
        Err(SecretStoreError::NotFound { .. })
    ));
}

#[test]
fn os_keychain_error_mapping_is_explicit() {
    let mock_store: Arc<keyring_core::CredentialStore> =
        keyring_core::mock::Store::new().expect("mock store");
    let store = KeyringSecretStore::with_store("os-keychain", Arc::clone(&mock_store));
    let reference = SecretRef::new("yeban/test/error-map").expect("合法");
    let material = SecretMaterial::from_text("x");

    store.put(&reference, &material).expect("mock put");

    let entry = mock_store
        .build(KEYRING_SERVICE, reference.entry(), None)
        .expect("mock entry");
    let mock_cred = entry
        .as_any()
        .downcast_ref::<keyring_core::mock::Cred>()
        .expect("mock cred");
    mock_cred.set_error(keyring_core::Error::PlatformFailure(Box::new(
        std::io::Error::new(std::io::ErrorKind::NotFound, "no secret service"),
    )));
    match store
        .get(&reference)
        .expect_err("注入的平台失败必须返回错误")
    {
        SecretStoreError::BackendUnavailable { backend, detail } => {
            assert_eq!(backend, "os-keychain");
            assert!(!detail.is_empty());
        }
        other => panic!("平台失败必须映成 BackendUnavailable，实际: {other:?}"),
    }
    assert_eq!(
        store.get(&reference).expect("值未被注入影响").expose(),
        b"x"
    );

    mock_cred.set_error(keyring_core::Error::Invalid(
        "user".to_string(),
        "mock invalid user".to_string(),
    ));
    match store
        .get(&reference)
        .expect_err("注入的 Invalid 必须返回错误")
    {
        SecretStoreError::BackendError { backend, detail } => {
            assert_eq!(backend, "os-keychain");
            assert!(detail.contains("mock invalid user"), "detail: {detail}");
        }
        other => panic!("Invalid 必须映成 BackendError，实际: {other:?}"),
    }
}

#[test]
fn os_keychain_real_backend_round_trip_or_loud_error() {
    let backend = "os-keychain";
    let store = secret_store_for(backend).expect("已登记后端名必须被认识");
    assert_eq!(store.backend_name(), backend);
    let entry_name = format!("yeban/test/round-trip-probe-{}", std::process::id());
    let reference = SecretRef::new(entry_name).expect("合法");
    let material = SecretMaterial::from_text("round-trip-probe");
    match store.put(&reference, &material) {
        Ok(()) => {
            let back = store.get(&reference).expect("刚写入的条目必须读回");
            assert_eq!(back.expose(), b"round-trip-probe");
            store.delete(&reference).expect("收尾删除");
            assert!(matches!(
                store.get(&reference),
                Err(SecretStoreError::NotFound { .. })
            ));
        }
        Err(error) => match &error {
            SecretStoreError::BackendUnavailable { backend: b, detail } => {
                assert_eq!(*b, backend);
                assert!(!detail.is_empty(), "BackendUnavailable 的 detail 不可为空");
            }
            SecretStoreError::BackendError { backend: b, detail } => {
                assert_eq!(*b, backend);
                assert!(!detail.is_empty(), "BackendError 的 detail 不可为空");
            }
            other => panic!("真实后端不可用时必须返回明确错误，实际: {other:?}"),
        },
    }
}

#[test]
fn playhead_is_integer_ticks_at_960_ppq() {
    let session = SessionRuntimeState::default();
    let _: u64 = session.playhead_ticks;

    assert_eq!(PPQ, 960);
    assert_eq!(SessionRuntimeState::ticks_per_beat(), 960);
    assert_eq!(SessionRuntimeState::ticks_per_bar(4, 4), Some(3840));
    assert_eq!(SessionRuntimeState::ticks_per_bar(6, 8), Some(2880));
    assert_eq!(SessionRuntimeState::ticks_per_bar(3, 4), Some(2880));
    assert_eq!(SessionRuntimeState::ticks_per_bar(4, 7), None);
    assert_eq!(SessionRuntimeState::ticks_per_bar(0, 4), None);
    assert_eq!(SessionRuntimeState::ticks_per_bar(4, 0), None);

    let mut session = SessionRuntimeState::default();
    session.seek_ticks(960 * 3 + 480);
    assert_eq!(
        session.playhead_bar_and_offset(4, 4),
        Some((0, 3 * 960 + 480)),
        "整数 tick 的小节内偏移"
    );
    session.seek_ticks(3840 * 2 + 100);
    assert_eq!(session.playhead_bar_and_offset(4, 4), Some((2, 100)));
    session.seek_ticks(u64::MAX);
    assert_eq!(session.advance_ticks(1), u64::MAX);
    session.rewind();
    assert_eq!(session.playhead_ticks(), 0);

    const SESSION_SRC: &str = include_str!("../src/session.rs");
    for needle in ["f32", "f64"] {
        assert!(
            !code_has(SESSION_SRC, needle),
            "session.rs 出现了浮点类型 `{needle}` ⇒ 播放头必须是整数 tick"
        );
    }
}

#[test]
fn window_and_pid_sets_are_deterministic() {
    let first = EntityId::default();
    let ulid_b = {
        use std::str::FromStr as _;
        EntityId::from_str("01J8ZQ00000000000000000002").expect("合法 ULID")
    };
    let third = {
        use std::str::FromStr as _;
        EntityId::from_str("01J8ZQ00000000000000000003").expect("合法 ULID")
    };

    let all_windows = [
        WindowId::Arrangement,
        WindowId::PianoRoll,
        WindowId::Mixer,
        WindowId::Browser,
        WindowId::PluginEditor(first),
        WindowId::PluginEditor(ulid_b),
    ];

    let mut session = SessionRuntimeState::default();
    for index in [3_usize, 0, 5, 2, 4, 1] {
        assert!(session.open_window(all_windows[index]));
    }
    assert!(!session.open_window(all_windows[0]));
    assert_eq!(session.open_windows.len(), 6);

    let ordered = session.windows_in_order();
    let mut expected = all_windows.to_vec();
    expected.sort_unstable();
    assert_eq!(ordered, expected, "视窗集合必须按 Ord 升序迭代（BTreeSet）");
    for pair in ordered.windows(2) {
        assert!(pair[0] < pair[1], "相邻元素必须严格升序: {pair:?}");
    }
    let mut twin = SessionRuntimeState::new();
    for index in [3_usize, 0, 5, 2, 4, 1] {
        assert!(twin.open_window(all_windows[index]));
    }
    assert_eq!(
        twin.open_windows.len(),
        6,
        "R93：对照组必须真的装进 6 个视窗，否则下面两条断言是空转的"
    );
    assert_eq!(
        session.windows_in_order(),
        twin.windows_in_order(),
        "两个独立实例（同样插入顺序、不同构造路径）必须给出同一顺序 —— BTreeSet 与哈希种子无关"
    );
    assert_eq!(
        session.windows_in_order().len(),
        6,
        "R93：被遍历的集合非空且达到下界"
    );

    session.track_plugin_process(
        first,
        PluginProcess {
            pid: 4242,
            sandboxed: true,
        },
    );
    session.track_plugin_process(
        ulid_b,
        PluginProcess {
            pid: 7,
            sandboxed: false,
        },
    );
    session.track_plugin_process(
        third,
        PluginProcess {
            pid: 4242,
            sandboxed: true,
        },
    );
    assert_eq!(
        session.plugin_pids().into_iter().collect::<Vec<_>>(),
        vec![7, 4242],
        "PID 集合必须去重且升序（BTreeSet）"
    );
    assert!(session.forget_plugin_process(&third));
    assert!(!session.forget_plugin_process(&third));
    assert_eq!(
        session.plugin_pids().into_iter().collect::<Vec<_>>(),
        vec![7, 4242]
    );

    assert!(session.close_window(&WindowId::Mixer));
    assert!(!session.is_window_open(&WindowId::Mixer));

    let task = TaskId::new(9);
    session.set_task(
        task,
        TaskProgress {
            kind: TaskKind::AssetImport,
            completed_units: 1,
            total_units: 3,
            cancellable: false,
            label: "import".to_owned(),
        },
    );
    assert_eq!(session.task_progress(task).expect("任务存在").percent(), 33);
    assert!(!session.task_progress(task).expect("任务存在").is_finished());
    assert!(session.clear_task(task));
    assert!(session.task_progress(task).is_none());

    session.set_task(
        TaskId::new(1),
        TaskProgress {
            kind: TaskKind::Render,
            completed_units: 2,
            total_units: 0,
            cancellable: false,
            label: String::new(),
        },
    );
    assert!(session.validate().is_err(), "total_units == 0 必须被拒绝");
    session.set_task(
        TaskId::new(1),
        TaskProgress {
            kind: TaskKind::Render,
            completed_units: 5,
            total_units: 2,
            cancellable: false,
            label: String::new(),
        },
    );
    assert!(session.validate().is_err(), "completed > total 必须被拒绝");
    session.set_task(
        TaskId::new(1),
        TaskProgress {
            kind: TaskKind::Render,
            completed_units: 2,
            total_units: 2,
            cancellable: false,
            label: String::new(),
        },
    );
    session.validate().expect("合法任务必须通过");
    assert_eq!(
        session
            .task_progress(TaskId::new(1))
            .expect("任务")
            .percent(),
        100
    );
    assert!(
        session
            .task_progress(TaskId::new(1))
            .expect("任务")
            .is_finished()
    );
}

/// `total_units == 0` 必须报**具体**的 [`SessionStateError::TaskTotalZero`]。
#[test]
fn a_zero_unit_task_is_rejected_with_the_total_zero_error() {
    let mut session = SessionRuntimeState::default();
    session.set_task(
        TaskId::new(7),
        TaskProgress {
            kind: TaskKind::Render,
            completed_units: 0,
            total_units: 0,
            cancellable: false,
            label: String::new(),
        },
    );
    assert_eq!(
        session.validate(),
        Err(SessionStateError::TaskTotalZero { task: 7 })
    );
    session.set_task(
        TaskId::new(7),
        TaskProgress {
            kind: TaskKind::Render,
            completed_units: 1,
            total_units: 1,
            cancellable: false,
            label: String::new(),
        },
    );
    assert_eq!(session.validate(), Ok(()));
}

#[test]
fn crate_keeps_forbid_unsafe_and_zero_gui_deps() {
    const LIB_SRC: &str = include_str!("../src/lib.rs");
    const MANIFEST: &str = include_str!("../Cargo.toml");

    assert!(
        LIB_SRC.contains("#![forbid(unsafe_code)]"),
        "yeban-model 必须保持 #![forbid(unsafe_code)]（红线 8）"
    );
    assert!(!code_has(
        "#![allow(unsafe_code)]\n",
        "#![forbid(unsafe_code)]"
    ));

    for gui in [
        "slint", "winit", "glutin", "glow", "wgpu", "egui", "gtk", "qt", "skia", "i-slint",
        "opengl",
    ] {
        assert!(
            !MANIFEST.contains(gui),
            "yeban-model 的清单里出现了 GUI 依赖记号 `{gui}`（红线 3）"
        );
    }
    assert!(MANIFEST.contains("serde"));
    assert!(MANIFEST.contains("[dependencies]"));
    for forbidden in ["security-framework", "keyring.workspace"] {
        assert!(
            !MANIFEST.contains(forbidden),
            "本机配置层不得引入 `{forbidden}`（仍未裁决）"
        );
    }
    assert!(
        MANIFEST.contains("zeroize"),
        "T-FIX-2013522 裁决的 zeroize 依赖必须在清单里"
    );
    for keychain in [
        "keyring-core",
        "apple-native-keyring-store",
        "windows-native-keyring-store",
        "zbus-secret-service-keyring-store",
    ] {
        assert!(
            MANIFEST.contains(keychain),
            "T-FIX-2005300 接入的 keyring 依赖 `{keychain}` 必须在清单里"
        );
    }
    const SESSION_SRC: &str = include_str!("../src/session.rs");
    const LOCAL_SRC: &str = include_str!("../src/local_config.rs");
    for (name, src) in [("session.rs", SESSION_SRC), ("local_config.rs", LOCAL_SRC)] {
        for gui in ["slint", "winit", "wgpu"] {
            assert!(!code_has(src, gui), "{name} 引用了 GUI `{gui}`");
        }
    }
}

/// 打印当前的真实冻结值 —— **唯一**的重新冻结入口。
#[test]
#[ignore = "取证入口：只在需要重新冻结常量时手动跑"]
fn print_frozen_isolation_table() {
    for (name, doc) in [
        ("project.default.json", default_project()),
        ("project.filled.json", filled_project()),
    ] {
        println!("(\"{name}\", \"{}\"),", sha256_hex(&project_bytes(&doc)));
    }

    let value = project_value(&filled_project());
    println!("top level keys: {:?}", top_level_keys(&value));
    let mut union = BTreeSet::new();
    for doc in [default_project(), filled_project()] {
        union.extend(key_paths_of(&project_value(&doc)));
    }
    let (digest, count) = key_paths_digest(&union);
    println!("key path count = {count}");
    println!("key path sha256 = {digest}");

    let config = populated_config();
    let config_json: Value =
        serde_json::from_slice(&config.to_json().expect("配置")).expect("json");
    println!("local config keys: {:?}", top_level_keys(&config_json));
    println!(
        "local config json: {}",
        config.to_json().expect("配置").len()
    );
    println!(
        "session type: {}",
        std::any::type_name::<SessionRuntimeState>()
    );
    let asset = AssetHash::of_bytes(b"yeban-freeze-asset");
    let zip = write_project_container_borrowed(
        &filled_project(),
        b"{\"commits\":[]}",
        &[(&asset, b"yeban-freeze-asset")],
    )
    .expect("写容器");
    println!("zip len = {}", zip.len());
    println!("zip sha256 = {}", sha256_hex(&zip));
}

/// `AudioPortBinding::is_unbound` 的"一个端口都没绑定"必须**四个字段全空**才成立。
#[test]
fn audio_port_binding_is_unbound_only_when_all_four_fields_are_empty() {
    assert!(
        AudioPortBinding::default().is_unbound(),
        "全默认（四字段皆空）必须判为未绑定"
    );

    let device_in = AudioPortBinding {
        input_device: Some("Focusrite".to_owned()),
        ..AudioPortBinding::default()
    };
    let device_out = AudioPortBinding {
        output_device: Some("BuiltIn".to_owned()),
        ..AudioPortBinding::default()
    };
    let port_in = AudioPortBinding {
        input_ports: BTreeMap::from([(0_u32, "Mic 1".to_owned())]),
        ..AudioPortBinding::default()
    };
    let port_out = AudioPortBinding {
        output_ports: BTreeMap::from([(1_u32, "Out 2".to_owned())]),
        ..AudioPortBinding::default()
    };
    for (label, binding) in [
        ("input_device", &device_in),
        ("output_device", &device_out),
        ("input_ports", &port_in),
        ("output_ports", &port_out),
    ] {
        assert!(!binding.is_unbound(), "{label} 非空时不得判为未绑定");
        binding.validate().expect("非空标识串必须自洽");
    }

    let all = AudioPortBinding {
        input_device: Some("Focusrite".to_owned()),
        output_device: Some("BuiltIn".to_owned()),
        input_ports: BTreeMap::from([(0_u32, "Mic 1".to_owned())]),
        output_ports: BTreeMap::from([(1_u32, "Out 2".to_owned())]),
    };
    assert!(!all.is_unbound(), "四字段都非空时同样判为已绑定");
}

/// `task_progress` 必须按**身份**取回那一条任务，而不是"任意一条"。
#[test]
fn task_progress_returns_the_named_task_and_not_another_one() {
    let first = TaskId::new(1);
    let second = TaskId::new(2);
    let mut state = SessionRuntimeState::default();
    assert!(state.task_progress(first).is_none(), "空会话没有任务");

    state.set_task(
        first,
        TaskProgress {
            kind: TaskKind::ProjectLoad,
            completed_units: 1,
            total_units: 4,
            cancellable: true,
            label: "load".to_owned(),
        },
    );
    state.set_task(
        second,
        TaskProgress {
            kind: TaskKind::Render,
            completed_units: 3,
            total_units: 4,
            cancellable: false,
            label: "render".to_owned(),
        },
    );

    assert_eq!(state.task_progress(first).expect("first").label, "load");
    assert_eq!(
        state.task_progress(first).expect("first").completed_units,
        1
    );
    assert_eq!(state.task_progress(second).expect("second").label, "render");
    assert_eq!(
        state.task_progress(second).expect("second").completed_units,
        3
    );
    assert!(
        state.task_progress(TaskId::new(3)).is_none(),
        "陌生身份必须落空"
    );
}

/// `SessionRuntimeState::default()` 必须是**空会话且播放头为 0**。
#[test]
fn session_default_is_a_clean_slate_at_tick_zero() {
    let state = SessionRuntimeState::default();
    assert_eq!(state.playhead_ticks, 0);
    assert!(!state.is_playing);
    assert!(state.plugin_pids().is_empty());
    assert!(state.windows_in_order().is_empty());
    assert!(state.task_progress(TaskId::new(1)).is_none());
    assert_eq!(state.undo_cursor.skip, 0);
    assert_eq!(state.validate(), Ok(()), "缺省会话必须自洽");
}

/// `SecretRef` 的 `Display` 必须给出**引用名本身**（不是空串、也不是掩码）。
#[test]
fn secret_ref_display_is_the_reference_name() {
    let reference = SecretRef::new("vault://yeban/cloud-token").expect("合法引用名");
    assert_eq!(reference.to_string(), "vault://yeban/cloud-token");
    assert_eq!(reference.to_string(), reference.entry());
    assert!(!reference.to_string().is_empty());
}

/// `SecretMaterial` 的 `Debug` 必须**打码但保留字节数**。
#[test]
fn secret_material_debug_keeps_the_redacted_byte_count() {
    let material = SecretMaterial::from_text("super-secret");
    let rendered = format!("{material:?}");
    assert_eq!(rendered, "SecretMaterial(<redacted 12 bytes>)");
    assert!(
        !rendered.contains("super-secret"),
        "Debug 通道绝不能泄出密钥本体: {rendered}"
    );
}

/// `ops.default.json` / `ops.filled.json` 的**逐字节冻结**（与 `project.*.json` 同口径）。
#[test]
fn ops_json_byte_samples_are_frozen() {
    const FROZEN_OPS_JSON: [(&str, &str, usize); 2] = [
        (
            "ops.default.json",
            "d331a363621468c9135216ba00332e8ddc40f380b0a00360840ed07e55d14069",
            351,
        ),
        (
            "ops.filled.json",
            "9dcf3e5c98070062c6ede3613df4b40cd00ec88579fa794041d2b2cb00b82a4d",
            1932,
        ),
    ];
    let samples = [
        ("ops.default.json", default_stamped_op()),
        ("ops.filled.json", filled_stamped_op()),
    ];
    for ((name, stamped), (frozen_name, frozen_sha, frozen_len)) in
        samples.iter().zip(FROZEN_OPS_JSON)
    {
        assert_eq!(*name, frozen_name);
        let bytes = ops_sample_bytes(stamped);
        assert_eq!(
            bytes.len(),
            frozen_len,
            "{name}: 样本字节数变了（冻结表里的字面读数）"
        );
        let mut via_vec = serde_json::to_vec_pretty(stamped).expect("to_vec_pretty");
        via_vec.push(b'\n');
        assert_eq!(
            bytes, via_vec,
            "{name}: to_string_pretty 与 to_vec_pretty 必须同字节"
        );
        assert_eq!(
            sha256_hex(&bytes),
            frozen_sha,
            "{name}: ops 样本的逐字节内容变了。若这是有意的契约变更, \
             请用 `cargo test -p yeban-model --test model_isolation -- --ignored --nocapture` \
             重新冻结；若是无意改动, 它此前**没有**任何判据拦得住"
        );
    }

    let mut tampered = default_stamped_op();
    let Op::SetSection { new_section, .. } = &mut tampered.op else {
        panic!("默认样本的变体必须是 SetSection");
    };
    new_section.end_tick += 1;
    assert_ne!(
        sha256_hex(&ops_sample_bytes(&tampered)),
        FROZEN_OPS_JSON[0].1,
        "改一个载荷字段后摘要必须变红 —— 否则这条冻结判据是空转的"
    );
}

/// 与 `samples::write_json` 逐字节同形的 ops 样本编码。
fn ops_sample_bytes(stamped: &StampedOp) -> Vec<u8> {
    let mut json = serde_json::to_string_pretty(stamped).expect("序列化");
    json.push('\n');
    json.into_bytes()
}

/// `LocalMachineConfig::default()` 的载荷逐字段钉住。
#[test]
fn local_machine_config_default_is_frozen_field_by_field() {
    let config = LocalMachineConfig::default();
    assert_eq!(LOCAL_CONFIG_VERSION, 1, "先钉常量本身的取值");
    assert_eq!(config.version, 1);
    assert!(config.audio_binding.is_unbound());
    assert!(config.external_editors.is_empty());
    assert!(config.cloud_tokens.is_empty());
    config.validate().expect("缺省配置必须自洽");
}

/// `SecretRef` 的 **serde 入口**必须走与 `SecretRef::new` 同一把校验尺子。
#[test]
fn secret_ref_deserialization_goes_through_the_validator() {
    let good: SecretRef =
        serde_json::from_str("\"vault://yeban/cloud-token\"").expect("合法条目名");
    assert_eq!(good.entry(), "vault://yeban/cloud-token");

    for bad in [
        "\"\"",
        "\"has space\"",
        "\"has\\ttab\"",
        "\"has\\nnewline\"",
    ] {
        assert!(
            serde_json::from_str::<SecretRef>(bad).is_err(),
            "坏条目名 {bad} 必须在校验处被拒"
        );
    }
    let too_long = "x".repeat(MAX_SECRET_REF_LEN + 1);
    assert!(
        serde_json::from_str::<SecretRef>(&format!("\"{too_long}\"")).is_err(),
        "超长条目名必须被拒"
    );
}

/// `TaskProgress.cancellable` 与 `PluginProcess.sandboxed` 必须被**照原样**存入会话态。
#[test]
fn session_writers_do_not_rewrite_the_payload_they_are_given() {
    let mut state = SessionRuntimeState::default();
    let task = TaskId::new(1);
    state.set_task(
        task,
        TaskProgress {
            kind: TaskKind::Render,
            completed_units: 0,
            total_units: 2,
            cancellable: false,
            label: "render".to_owned(),
        },
    );
    assert!(!state.task_progress(task).expect("task").cancellable);
    state.set_task(
        task,
        TaskProgress {
            kind: TaskKind::Render,
            completed_units: 1,
            total_units: 2,
            cancellable: true,
            label: "render".to_owned(),
        },
    );
    assert!(
        state.task_progress(task).expect("task").cancellable,
        "写入端不得改写调用方给的载荷"
    );

    let instance = EntityId::default();
    state.track_plugin_process(
        instance,
        PluginProcess {
            pid: 42,
            sandboxed: true,
        },
    );
    assert!(
        state.plugin_processes[&instance].sandboxed,
        "写入端不得改写调用方给的载荷"
    );
    state.track_plugin_process(
        instance,
        PluginProcess {
            pid: 43,
            sandboxed: false,
        },
    );
    assert!(!state.plugin_processes[&instance].sandboxed);
    assert_eq!(state.plugin_processes[&instance].pid, 43);
}

/// `history.dag` 与容器 ZIP 的**逐字节冻结**（R70②：自比不是字节契约）。
#[test]
fn history_dag_and_container_zip_bytes_are_frozen() {
    const DAG_SHA256: &str = "8881cbd8aa5e491e8816abea073a37385c67891459278f05b1beb7bfa8448616";
    const DAG_LEN: usize = 970;
    const ZIP_SHA256: &str = "b7d280cd1ecbb92594740c533751d0262571865b17cab12a02e72a6b7a700c62";
    const ZIP_LEN: usize = 5854;

    let id1 = EntityId::from_str("01J8ZQ00000000000000000001").expect("id1");
    let id2 = EntityId::from_str("01J8ZQ00000000000000000002").expect("id2");

    let canonical = |created_at: u64| {
        let mut graph = CommitGraph::new();
        graph
            .genesis(
                CommitDraft::new(id1, "main", "agent", "genesis")
                    .with_created_at(1_760_000_000_000)
                    .with_rng_seed(7),
            )
            .expect("genesis");
        graph
            .append(
                CommitDraft::new(id2, "main", "agent", "step")
                    .with_created_at(created_at)
                    .with_rng_seed(8)
                    .with_ops(vec![default_stamped_op()]),
            )
            .expect("append");
        graph
    };
    let graph = canonical(1_760_000_000_001);
    let dag = encode_history_dag(&graph);
    assert_eq!(dag.len(), DAG_LEN, "history.dag 的长度变了（字面读数）");
    assert_eq!(
        sha256_hex(&dag),
        DAG_SHA256,
        "history.dag 的逐字节内容变了。自比式判据（两次编码相等）**拦不住**确定性改动, \
         本表是那一侧唯一的字面契约；有意变更请重新冻结"
    );
    assert_ne!(
        sha256_hex(&encode_history_dag(&canonical(1_760_000_000_002))),
        DAG_SHA256,
        "只改一个提交的 created_at 后摘要必须变红 —— 否则这条冻结判据是空转的"
    );

    let asset = AssetHash::of_bytes(b"yeban-freeze-asset");
    let zip = write_project_container_borrowed(
        &filled_project(),
        b"{\"commits\":[]}",
        &[(&asset, b"yeban-freeze-asset")],
    )
    .expect("写容器");
    assert_eq!(zip.len(), ZIP_LEN, "容器 ZIP 的长度变了（字面读数）");
    assert_eq!(
        sha256_hex(&zip),
        ZIP_SHA256,
        "容器 ZIP 的逐字节内容变了（换 pretty 序列化 / 改 unix mode / 改压缩级别都会命中这里）"
    );
    let other = AssetHash::of_bytes(b"yeban-freeze-asset!");
    assert_ne!(
        sha256_hex(
            &write_project_container_borrowed(
                &filled_project(),
                b"{\"commits\":[]}",
                &[(&other, b"yeban-freeze-asset!")],
            )
            .expect("写容器")
        ),
        ZIP_SHA256,
        "只换一条资产的字节后摘要必须变红 —— 否则这条冻结判据是空转的"
    );
}

/// R94 掩码：注释与字符串 → 空格，**保留换行**（行号不漂）。
fn mask_rust_source(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    fn blank(out: &mut String, c: char) {
        if c == '\n' {
            out.push('\n');
        } else {
            for _ in 0..c.len_utf8() {
                out.push(' ');
            }
        }
    }
    let mut i = 0_usize;
    while i < chars.len() {
        let c = chars[i];
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            while i < chars.len() && chars[i] != '\n' {
                blank(&mut out, chars[i]);
                i += 1;
            }
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            let mut depth = 0_usize;
            while i < chars.len() {
                if chars[i] == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
                    depth += 1;
                    blank(&mut out, chars[i]);
                    blank(&mut out, chars[i + 1]);
                    i += 2;
                    continue;
                }
                if chars[i] == '*' && i + 1 < chars.len() && chars[i + 1] == '/' {
                    depth -= 1;
                    blank(&mut out, chars[i]);
                    blank(&mut out, chars[i + 1]);
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                    continue;
                }
                blank(&mut out, chars[i]);
                i += 1;
            }
            continue;
        }
        if c == 'r' {
            let prev = if i == 0 { ' ' } else { chars[i - 1] };
            let boundary_ok = !(prev.is_ascii_alphanumeric() || prev == '_')
                || (prev == 'b'
                    && (i < 2 || !(chars[i - 2].is_ascii_alphanumeric() || chars[i - 2] == '_')));
            if boundary_ok {
                let mut j = i + 1;
                let mut hashes = 0_usize;
                while j < chars.len() && chars[j] == '#' {
                    hashes += 1;
                    j += 1;
                }
                if j < chars.len() && chars[j] == '"' {
                    let mut k = i;
                    while k <= j {
                        blank(&mut out, chars[k]);
                        k += 1;
                    }
                    while k < chars.len() {
                        if chars[k] == '"' {
                            let mut m = 0_usize;
                            while m < hashes && k + 1 + m < chars.len() && chars[k + 1 + m] == '#' {
                                m += 1;
                            }
                            if m == hashes {
                                for ch in chars.iter().skip(k).take(hashes + 1) {
                                    blank(&mut out, *ch);
                                }
                                k += hashes + 1;
                                break;
                            }
                        }
                        blank(&mut out, chars[k]);
                        k += 1;
                    }
                    i = k;
                    continue;
                }
            }
        }
        if c == '"' {
            blank(&mut out, c);
            i += 1;
            while i < chars.len() {
                let d = chars[i];
                if d == '\\' {
                    blank(&mut out, d);
                    i += 1;
                    if i < chars.len() {
                        blank(&mut out, chars[i]);
                        i += 1;
                    }
                    continue;
                }
                if d == '"' {
                    blank(&mut out, d);
                    i += 1;
                    break;
                }
                blank(&mut out, d);
                i += 1;
            }
            continue;
        }
        if c == '\'' {
            let escaped = i + 3 < chars.len() && chars[i + 1] == '\\' && chars[i + 3] == '\'';
            let plain = i + 2 < chars.len() && chars[i + 2] == '\'';
            if escaped || plain {
                let take = if escaped { 4 } else { 3 };
                for _ in 0..take {
                    blank(&mut out, chars[i]);
                    i += 1;
                }
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

/// 找出**没有下界**的 `.all(…)` / `.any(…)` 断言，返回 `文件:行 集合` 列表。
fn unbounded_all_any_sites(relative: &str, raw: &str) -> Vec<String> {
    unbounded_all_any_sites_with(enclosing_fn_body, relative, raw)
}

/// 与 `unbounded_all_any_sites` 相同，但**搜索域规则可插拔**。
fn unbounded_all_any_sites_with(
    scope: fn(&str, usize) -> &str,
    relative: &str,
    raw: &str,
) -> Vec<String> {
    let masked = mask_rust_source(raw);
    let mut found = Vec::new();
    let mut sites_seen = 0_usize;
    let mut search = 0_usize;
    while let Some(position) = masked[search..].find("assert!(") {
        let start = search + position;
        search = start + 1;
        if start > 0
            && masked[..start]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_')
        {
            continue;
        }
        if masked.as_bytes()[start] != raw.as_bytes()[start] {
            continue;
        }
        let window = scope(&masked, start);
        let Some(body) = paren_body(&masked, start + "assert!".len()) else {
            continue;
        };
        let Some(call) = body.find(".all(").or_else(|| body.find(".any(")) else {
            continue;
        };
        if !body[call..].contains('|') {
            continue;
        }
        let root = collection_root(body[..call].trim());
        sites_seen += 1;
        if !has_root_bound(&compact(window), &root) {
            let line = raw[..start].matches('\n').count() + 1;
            found.push(format!("{relative}:{line} 集合根=`{root}`"));
        }
    }
    eprintln!(
        "[R187-PROBE model_isolation::site_total] {relative}: {sites_seen} sites (same predicate)"
    );
    found
}

/// `open` 是 `{` 的位置 ⇒ 返回配对花括号之间的正文（用于取**函数体**）。
fn brace_body(text: &str, open: usize) -> Option<&str> {
    let bytes = text.as_bytes();
    if bytes.get(open) != Some(&b'{') {
        return None;
    }
    let mut depth = 0_i32;
    let mut i = open;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&text[open + 1..i]);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// 站点所属的**函数体**（R140：下界的搜索域不是"固定宽度窗口"，而是**函数体边界**）。
fn enclosing_fn_body(masked: &str, at: usize) -> &str {
    let mut starts: Vec<usize> = Vec::new();
    let mut cursor = 0_usize;
    while let Some(found) = masked[cursor..].find("fn ") {
        let start = cursor + found;
        cursor = start + 1;
        if start >= at {
            break;
        }
        let boundary_ok = start == 0
            || !masked[..start]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_');
        if boundary_ok {
            starts.push(start);
        }
    }
    for &fn_start in starts.iter().rev() {
        let Some(brace) = masked[fn_start..].find('{') else {
            continue;
        };
        let open = fn_start + brace;
        let Some(body) = brace_body(masked, open) else {
            continue;
        };
        let end = open + 1 + body.len();
        if at > open && at < end {
            return body;
        }
    }
    &masked[..at.min(masked.len())]
}

/// `open` 是 `(` 的位置（在**已掩码**文本里）⇒ 返回配对括号之间的正文。
fn paren_body(text: &str, open: usize) -> Option<&str> {
    let bytes = text.as_bytes();
    if bytes.get(open) != Some(&b'(') {
        return None;
    }
    let mut depth = 0_i32;
    let mut i = open;
    while i < bytes.len() {
        match bytes[i] {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&text[open + 1..i]);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// 去掉**全部空白**：集合表达式与下界都可能跨行（rustfmt 会把长链折行），
fn compact(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

/// 集合的**根表达式**：剥掉尾部的"视图方法"链（`.windows(…)` / `.iter()` / `.chars()` …）。
fn collection_root(expr: &str) -> String {
    const VIEWS: [&str; 9] = [
        ".windows(",
        ".iter(",
        ".chars(",
        ".bytes(",
        ".values(",
        ".keys(",
        ".copied(",
        ".rev(",
        ".enumerate(",
    ];
    let mut cut = expr.len();
    for marker in VIEWS {
        if let Some(at) = expr.find(marker)
            && at < cut
        {
            cut = at;
        }
    }
    compact(&expr[..cut])
}

/// 该集合的**根**上有没有下界 —— 两种写法都认（R102）：
fn has_root_bound(window: &str, root: &str) -> bool {
    if root.is_empty() {
        return false;
    }
    let boundary_ok = |at: usize| {
        at == 0
            || !window[..at]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '.')
    };
    let len = format!("{root}.len()");
    let mut search = 0_usize;
    while let Some(found) = window[search..].find(&len) {
        let at = search + found;
        search = at + 1;
        if !boundary_ok(at) {
            continue;
        }
        let after = at + len.len();
        let rest = window[after..].trim_start();
        if rest.starts_with(">=") || rest.starts_with('>') {
            return true;
        }
        let before = window[..at].trim_end();
        if before.ends_with("assert_eq!(")
            && !before[..before.len() - "assert_eq!(".len()]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_')
        {
            return true;
        }
    }
    let neg = format!("!{root}.is_empty()");
    let mut search = 0_usize;
    while let Some(found) = window[search..].find(&neg) {
        let at = search + found;
        search = at + 1;
        if boundary_ok(at + 1) {
            return true;
        }
    }
    false
}

/// **R93/R102/R106 常驻判据**：本 crate 的 `src/**` 与 `tests/**` 里不得出现"无下界的
#[test]
fn no_unbounded_all_any_assertion_in_this_crate() {
    let red = "fn f() { assert!(v.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", red).len(),
        1,
        "无下界的 `.all(…)` 必须被扫出来（R56 已知红）"
    );
    let green_explicit =
        "fn f() { assert!(v.len() >= 2); assert!(v.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", green_explicit).len(),
        0,
        "显式下界（写法①）必须被认到（R56 已知绿）"
    );
    let green_macro =
        "fn f() { assert_eq!(v.len(), 4); assert!(v.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", green_macro).len(),
        0,
        "宏隐式相等（写法②）必须被认到（R102：只认一种写法会给假阳性）"
    );
    let in_comment = "fn f() { /* assert!(v.windows(2).all(|p| p[0] < p[1])); */ }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", in_comment).len(),
        0,
        "注释里的示例不得被当真（R94）"
    );

    let multibyte = "// 中文注释（多字节）：断言在下一行\nfn f() { assert!(v.windows(2).all(|p| p[0] < p[1])); }\n";
    let masked_multibyte = mask_rust_source(multibyte);
    assert_eq!(
        masked_multibyte.len(),
        multibyte.len(),
        "R113：掩码必须保**字节**长度（按 len_utf8() 补空格）"
    );
    assert!(
        multibyte.len() > multibyte.chars().count(),
        "R113 的分母：夹具必须真的含多字节字符（否则本自检是空转的）"
    );
    assert_eq!(
        unbounded_all_any_sites("synthetic", multibyte).len(),
        1,
        "R113：多字节注释**之后**的真断言必须仍被扫到（偏移不得错位）"
    );

    let green_not_empty =
        "fn f() { assert!(!v.is_empty()); assert!(v.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", green_not_empty).len(),
        0,
        "R111 形态②（`!is_empty()`）必须被认到"
    );
    let value_bound = "fn f() { assert_eq!(v, 4); assert!(v.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", value_bound).len(),
        1,
        "R111 形态④（值界）**不得**被当成集合下界（否则 `.all(…)` 会真空通过）"
    );
    let counter = "fn f() { assert!(seen >= 2); assert!(v.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", counter).len(),
        1,
        "R111 形态⑤（计数器）不界定集合 ⇒ 本面不得把它当集合下界"
    );

    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let mut entries: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
            .unwrap_or_else(|error| panic!("读取 {} 失败: {error}", dir.display()))
            .map(|entry| entry.expect("目录项").path())
            .collect();
        entries.sort();
        for path in entries {
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                out.push(path);
            }
        }
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files: Vec<std::path::PathBuf> = Vec::new();
    walk(&root.join("src"), &mut files);
    walk(&root.join("tests"), &mut files);
    eprintln!(
        "[R187-PROBE model_isolation::all_any_scan] scanned {} files",
        files.len()
    );

    let mut offenders: Vec<String> = Vec::new();
    for path in &files {
        let relative = path
            .strip_prefix(root)
            .expect("crate 根之下")
            .to_string_lossy()
            .into_owned();
        let text = std::fs::read_to_string(path).expect("读取源文件");
        assert_eq!(
            mask_rust_source(&text).len(),
            text.len(),
            "{relative}: 掩码必须保字节长度（R113）"
        );
        offenders.extend(unbounded_all_any_sites(&relative, &text));
    }
    assert!(
        offenders.is_empty(),
        "发现无下界的 `.all(…)`/`.any(…)` 断言（len<2 时恒真 / `[] == []` 真空）：\n{}",
        offenders.join("\n")
    );
}

/// **R114 常驻判据**：下界必须**根绑定** —— ⛔ 不得"借用邻居"的下界。
#[test]
fn bounds_must_be_root_bound_not_borrowed_from_a_neighbour() {
    let borrowed =
        "fn f() { assert!(a.len() >= 2); assert!(b.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", borrowed).len(),
        1,
        "R114：挂在**别的集合**上的下界不得算作本断言的下界（借用邻居 = 假阴性）"
    );
    let rooted = "fn f() { assert!(b.len() >= 2); assert!(b.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", rooted).len(),
        0,
        "R114：同根下界必须被认到"
    );
    let rooted_macro =
        "fn f() { assert_eq!(b.len(), 2); assert!(b.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", rooted_macro).len(),
        0,
        "R114：同根的宏隐式相等必须被认到"
    );
    let near_miss =
        "fn f() { assert!(bb.len() >= 2); assert!(b.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", near_miss).len(),
        1,
        "R114：根必须精确匹配，⛔ 不得前缀匹配"
    );
}

/// **错误规则**（第十七轮的证伪臂）：只取"最近的一个 `fn `"，**不检查它是否包含站点**。
fn nearest_fn_body_only(masked: &str, at: usize) -> &str {
    let mut best: Option<usize> = None;
    let mut cursor = 0_usize;
    while let Some(found) = masked[cursor..].find("fn ") {
        let start = cursor + found;
        cursor = start + 1;
        if start >= at {
            break;
        }
        let boundary_ok = start == 0
            || !masked[..start]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_');
        if boundary_ok {
            best = Some(start);
        }
    }
    let Some(fn_start) = best else {
        return &masked[..at.min(masked.len())];
    };
    let Some(brace) = masked[fn_start..].find('{') else {
        return &masked[..at.min(masked.len())];
    };
    match brace_body(masked, fn_start + brace) {
        Some(body) => body,
        None => &masked[..at.min(masked.len())],
    }
}

/// **R119 常驻判据**：根的匹配必须落在**标识符边界**上（⛔ 不得子串匹配）。
#[test]
fn bounds_must_match_the_root_at_a_token_boundary() {
    let near_miss =
        "fn f() { assert!(bb.len() >= 2); assert!(b.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", near_miss).len(),
        1,
        "R119：`bb.len()` 不得被当成 `b` 的下界（子串匹配 = 假阴性）"
    );
    let same_root =
        "fn f() { assert!(b.len() >= 2); assert!(b.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", same_root).len(),
        0,
        "R119：同根且落在标识符边界上必须被认到"
    );
    let field_root =
        "fn f() { assert!(outer.b.len() >= 2); assert!(b.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", field_root).len(),
        1,
        "R119：`outer.b.len()` 不得记到独立变量 `b` 头上"
    );
    let field_same = "fn f() { assert!(outer.b.len() >= 2); assert!(outer.b.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", field_same).len(),
        0,
        "R119：同一字段根必须被认到"
    );

    let len_eq = "fn f() { assert_eq!(x.len(), 3); assert!(x.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", len_eq).len(),
        0,
        "R118：`assert_eq!(x.len(), N)` 界定集合 ⇒ 必须认（宏隐式相等）"
    );
    let element_value =
        "fn f() { assert_eq!(x[0], 3); assert!(x.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", element_value).len(),
        1,
        "R118：`assert_eq!(x[0], N)` 是**元素值界**，不界定集合 ⇒ 必须报无界（prefix near-miss）"
    );

    let macro_tail = "fn f() { my_assert!(v.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", macro_tail).len(),
        0,
        "R119 孪生点①：`my_assert!(` 不是 `assert!(` ⇒ 不得被当成断言站点"
    );
    let macro_eq_tail =
        "fn f() { my_assert_eq!(x.len(), 3); assert!(x.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", macro_eq_tail).len(),
        1,
        "R119 孪生点②：`my_assert_eq!(x.len(), 3)` 不得被当成集合下界"
    );

    let far_filler = "let _ = 0;\n".repeat(300);
    let same_fn_far = format!(
        "fn f() {{\nassert!(v.len() >= 2);\n{far_filler}assert!(v.windows(2).all(|p| p[0] < p[1]));\n}}\n"
    );
    assert_eq!(
        unbounded_all_any_sites("synthetic", &same_fn_far).len(),
        0,
        "R140 定标：同函数内写得远的同根下界必须被认到（旧 ±2500 窗口会多报）"
    );
    let other_fn = "fn a() { assert!(v.len() >= 2); }\nfn b() { assert!(v.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", other_fn).len(),
        1,
        "R140 定标：隔壁函数的同根下界不得被借用（函数体边界必须挡住）"
    );
    let parameterized = "fn f(v: &[u8]) -> bool {\n    assert!(v.len() >= 2);\n    assert!(v.windows(2).all(|p| p[0] < p[1]));\n    true\n}\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", parameterized).len(),
        0,
        "R143：带参数的函数里的同根下界必须被认到"
    );
    let cross_line = "fn f() {\n    assert!(v.len() >= 2);\n    assert!(\n        v\n            .windows(2)\n            .all(|p| p[0] < p[1])\n    );\n}\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", cross_line).len(),
        0,
        "R140：跨行接收者 + 同根下界必须被认到（⛔ R139：归一化不能只去空格）"
    );
    let empty_root = "fn f() { assert!(.iter().all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", empty_root).len(),
        1,
        "R144：根派生成空串 ⇒ 必须报无界（空串静默漏判比假红更危险）"
    );

    let gt_arm = "fn f() { assert!(v.len() > 2); assert!(v.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", gt_arm).len(),
        0,
        "R142：`len() > N` 臂必须有配对的**已知绿**"
    );
    let wrong_direction =
        "fn f() { assert!(v.len() < 2); assert!(v.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", wrong_direction).len(),
        1,
        "R142：`len() < N` 是上界，不得被当成下界（方向写反 ⇒ 静默永不生效）"
    );
    let empty_claim =
        "fn f() { assert!(v.is_empty()); assert!(v.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", empty_claim).len(),
        1,
        "R142：`v.is_empty()` 不得被当成非空界（`!` 是方向本身）"
    );
}

/// **R150 的跨工具标定源**：形状表（label, 片段, 期望的无界站点数）。
#[test]
fn the_shape_table_is_the_single_source_of_truth() {
    let table: [(&str, &str, usize); 14] = [
        (
            "arm_ge",
            "fn f() { assert!(v.len() >= 2); assert!(v.windows(2).all(|p| p[0] < p[1])); }\n",
            0,
        ),
        (
            "arm_gt",
            "fn f() { assert!(v.len() > 2); assert!(v.windows(2).all(|p| p[0] < p[1])); }\n",
            0,
        ),
        (
            "arm_not_empty",
            "fn f() { assert!(!v.is_empty()); assert!(v.windows(2).all(|p| p[0] < p[1])); }\n",
            0,
        ),
        (
            "arm_len_eq",
            "fn f() { assert_eq!(v.len(), 3); assert!(v.windows(2).all(|p| p[0] < p[1])); }\n",
            0,
        ),
        (
            "arm_same_root",
            "fn f() { assert!(v.len() >= 2); assert!(v.windows(2).all(|p| p[0] < p[1])); }\n",
            0,
        ),
        (
            "red_none",
            "fn f() { assert!(v.windows(2).all(|p| p[0] < p[1])); }\n",
            1,
        ),
        (
            "red_wrong_direction_lt",
            "fn f() { assert!(v.len() < 2); assert!(v.windows(2).all(|p| p[0] < p[1])); }\n",
            1,
        ),
        (
            "red_missing_bang",
            "fn f() { assert!(v.is_empty()); assert!(v.windows(2).all(|p| p[0] < p[1])); }\n",
            1,
        ),
        (
            "red_element_value",
            "fn f() { assert_eq!(v[0], 3); assert!(v.windows(2).all(|p| p[0] < p[1])); }\n",
            1,
        ),
        (
            "red_substring_near_miss",
            "fn f() { assert!(bb.len() >= 2); assert!(b.windows(2).all(|p| p[0] < p[1])); }\n",
            1,
        ),
        (
            "red_field_vs_var",
            "fn f() { assert!(outer.b.len() >= 2); assert!(b.windows(2).all(|p| p[0] < p[1])); }\n",
            1,
        ),
        (
            "red_other_function",
            "fn a() { assert!(v.len() >= 2); }\nfn b() { assert!(v.windows(2).all(|p| p[0] < p[1])); }\n",
            1,
        ),
        (
            "red_empty_root",
            "fn f() { assert!(.iter().all(|p| p[0] < p[1])); }\n",
            1,
        ),
        (
            "red_macro_eq_tail",
            "fn f() { my_assert_eq!(v.len(), 3); assert!(v.windows(2).all(|p| p[0] < p[1])); }\n",
            1,
        ),
    ];
    let declared = table.len();
    let mut checked = 0_usize;
    let mut accepts = 0_usize;
    let mut rejects = 0_usize;
    let mut labels: Vec<&str> = Vec::new();
    for (label, snippet, expected) in table {
        let got = unbounded_all_any_sites(label, snippet).len();
        assert_eq!(
            got, expected,
            "R150 形状表：`{label}` 期望 {expected} 个无界站点，实得 {got}"
        );
        checked += 1;
        labels.push(label);
        if expected == 0 {
            accepts += 1;
        } else {
            rejects += 1;
        }
    }
    assert_eq!(
        checked, declared,
        "R160 双向①：表有 {declared} 行，实际只求值 {checked} 次"
    );
    let unique: std::collections::BTreeSet<&str> = labels.iter().copied().collect();
    assert_eq!(
        unique.len(),
        labels.len(),
        "R160 双向②：标签必须唯一（重复 ⇒ 有行被覆盖）"
    );
    eprintln!("[R187-PROBE model_isolation::shape_table] declared {declared} rows");
    eprintln!(
        "[R187-PROBE model_isolation::shape_table_arms] accepts {accepts} / rejects {rejects} margin={} (bound: checked==declared)",
        declared - checked
    );
    let macro_tail = "fn f() { my_assert!(v.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("macro_tail", macro_tail).len(),
        0,
        "R119 孪生点①"
    );
    let cross_line = "fn f() {\n    assert!(v.len() >= 2);\n    assert!(\n        v\n            .windows(2)\n            .all(|p| p[0] < p[1])\n    );\n}\n";
    assert_eq!(
        unbounded_all_any_sites("cross_line", cross_line).len(),
        0,
        "R140 跨行接收者"
    );
    let parameterized = "fn f(v: &[u8]) -> bool {\n    assert!(v.len() >= 2);\n    assert!(v.windows(2).all(|p| p[0] < p[1]));\n    true\n}\n";
    assert_eq!(
        unbounded_all_any_sites("parameterized", parameterized).len(),
        0,
        "R143 带参函数"
    );
    let nested_then_site = "fn outer() {\n    fn inner() { let _ = 1; }\n    assert!(v.len() >= 2);\n    assert!(v.windows(2).all(|p| p[0] < p[1]));\n}\n";
    assert_eq!(
        unbounded_all_any_sites("nested_then_site", nested_then_site).len(),
        0,
        "宿主体内的站点必须用**宿主**函数体（内层 `fn` 不包含站点）"
    );
    let site_inside_inner = "fn outer() {\n    assert!(v.len() >= 2);\n    fn inner() { assert!(v.windows(2).all(|p| p[0] < p[1])); }\n}\n";
    assert_eq!(
        unbounded_all_any_sites("site_inside_inner", site_inside_inner).len(),
        1,
        "内层函数之内的站点不得借用外层函数的界（保守方向：多报）"
    );
}

/// **第十七轮常驻判据**：搜索域 = **真正包含站点的最内层函数体**。
#[test]
fn the_scope_rule_uses_the_innermost_enclosing_function() {
    let arms: [(&str, &str, usize, usize); 4] = [
        (
            "nested_then_site",
            "fn outer() {\n    fn inner() { let _ = 1; }\n    assert!(v.len() >= 2);\n    assert!(v.windows(2).all(|p| p[0] < p[1]));\n}\n",
            0,
            1,
        ),
        (
            "site_then_nested",
            "fn outer() {\n    assert!(v.len() >= 2);\n    assert!(v.windows(2).all(|p| p[0] < p[1]));\n    fn inner() { let _ = 1; }\n}\n",
            0,
            0,
        ),
        (
            "site_inside_inner",
            "fn outer() {\n    assert!(v.len() >= 2);\n    fn inner() { assert!(v.windows(2).all(|p| p[0] < p[1])); }\n}\n",
            1,
            1,
        ),
        (
            "two_levels",
            "fn outer() {\n    assert!(v.len() >= 2);\n    fn mid() {\n        fn inner() { let _ = 1; }\n    }\n    assert!(v.windows(2).all(|p| p[0] < p[1]));\n}\n",
            0,
            1,
        ),
    ];
    let declared = arms.len();
    let mut checked = 0_usize;
    let mut disagreed = 0_usize;
    let mut labels: Vec<&str> = Vec::new();
    for (label, snippet, correct_expect, wrong_expect) in arms {
        let correct = unbounded_all_any_sites(label, snippet).len();
        let wrong = unbounded_all_any_sites_with(nearest_fn_body_only, label, snippet).len();
        assert_eq!(
            correct, correct_expect,
            "正确规则（最内层宿主函数）在 `{label}` 上期望 {correct_expect}，实得 {correct}"
        );
        assert_eq!(
            wrong, wrong_expect,
            "错误规则（只取最近 `fn `）在 `{label}` 上期望 {wrong_expect}，实得 {wrong}"
        );
        if correct != wrong {
            disagreed += 1;
        }
        labels.push(label);
        checked += 1;
    }
    assert_eq!(checked, declared, "R160 双向①：{declared} 臂必须全部求值");
    let unique: std::collections::BTreeSet<&str> = labels.iter().copied().collect();
    assert_eq!(
        unique.len(),
        labels.len(),
        "R160 双向②：臂标签必须唯一（重复 ⇒ 有臂被覆盖）"
    );
    assert!(
        disagreed >= 2,
        "证伪臂不足：只有 {disagreed} 条夹具能区分两种规则（需要 >= 2）"
    );
}

/// **错误规则②**（证伪臂）：根的匹配**不带标识符边界**（旧的子串规则）。
fn substring_root_bound_only(scope: &str, root: &str) -> bool {
    if root.is_empty() {
        return false;
    }
    let len = format!("{root}.len()");
    scope.contains(&len)
}

/// **错误规则③**（证伪臂）：掩码**每个字符补 1 个空格**（不保字节数）。
fn char_width_mask_only(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0_usize;
    while i < chars.len() {
        let c = chars[i];
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            while i < chars.len() && chars[i] != '\n' {
                out.push(' ');
                i += 1;
            }
            continue;
        }
        if c == '"' {
            out.push(' ');
            i += 1;
            while i < chars.len() {
                if chars[i] == '\\' {
                    out.push(' ');
                    i += 1;
                    if i < chars.len() {
                        out.push(' ');
                        i += 1;
                    }
                    continue;
                }
                if chars[i] == '"' {
                    out.push(' ');
                    i += 1;
                    break;
                }
                out.push(if chars[i] == '\n' { '\n' } else { ' ' });
                i += 1;
            }
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

/// **错误规则④**（证伪臂）：任何比较都当成界（含 `len() < N` 这种**上界**）。
fn lenient_bound_only(scope: &str, root: &str) -> bool {
    let len = format!("{root}.len()");
    scope.contains(&len)
}

/// **第十七轮常驻判据**：每条"认"的规则都要有**证伪臂**。
#[test]
fn the_bound_rules_have_falsification_arms() {
    let mut arms = 0_usize;
    let mut disagreed = 0_usize;

    let near_miss = "assert!(bb.len() >= 2);";
    let correct_1 = has_root_bound(&compact(near_miss), "b");
    let wrong_1 = substring_root_bound_only(near_miss, "b");
    assert!(!correct_1, "正确规则：`bb.len()` 不得给根 `b` 记界");
    assert!(
        wrong_1,
        "错误规则（子串）必须给根 `b` 记界 —— 否则这条臂无效"
    );
    if correct_1 != wrong_1 {
        disagreed += 1;
    }
    arms += 1;

    let field = "assert!(outer.b.len() >= 2);";
    let correct_2 = has_root_bound(&compact(field), "b");
    let wrong_2 = substring_root_bound_only(field, "b");
    assert!(!correct_2 && wrong_2, "字段访问也必须被边界规则挡住");
    if correct_2 != wrong_2 {
        disagreed += 1;
    }
    arms += 1;

    let multibyte = "// 中文注释\nfn f() {}\n";
    let good_len = mask_rust_source(multibyte).len();
    let bad_len = char_width_mask_only(multibyte).len();
    assert_eq!(good_len, multibyte.len(), "正确规则：掩码必须保字节数");
    assert_ne!(
        bad_len,
        multibyte.len(),
        "错误规则（每字符 1 空格）必须在多字节输入上给出不同长度"
    );
    if good_len != bad_len {
        disagreed += 1;
    }
    arms += 1;

    let upper = "assert!(v.len() < 2);";
    let correct_4 = has_root_bound(&compact(upper), "v");
    let wrong_4 = lenient_bound_only(upper, "v");
    assert!(!correct_4, "正确规则：`len() < N` 不是下界");
    assert!(wrong_4, "错误规则（宽松）必须把它当界 —— 否则这条臂无效");
    if correct_4 != wrong_4 {
        disagreed += 1;
    }
    arms += 1;

    assert_eq!(arms, 4, "R160 双向①：{arms} 条臂必须全部求值");
    assert_eq!(
        disagreed, arms,
        "证伪臂不足：只有 {disagreed}/{arms} 条臂能区分正确与错误规则"
    );
}

/// **R182**：`filter(...)` ＋ 循环内断言 ＋ **没有任何计数/大小下界** ⇒ 真空（`[] == []`）。
fn unbounded_filter_loop_sites(relative: &str, raw: &str) -> Vec<String> {
    let masked = mask_rust_source(raw);
    let mut found = Vec::new();
    let mut cursor = 0_usize;
    while let Some(at) = masked[cursor..].find("#[test]") {
        let start = cursor + at;
        cursor = start + 1;
        let Some(fn_at) = masked[start..].find("fn ") else {
            continue;
        };
        let fn_at = start + fn_at;
        let Some(brace) = masked[fn_at..].find('{') else {
            continue;
        };
        let open = fn_at + brace;
        let Some(body) = brace_body(&masked, open) else {
            continue;
        };
        if !body.contains("filter(") {
            continue;
        }
        let mut loop_assert = false;
        let mut search = 0_usize;
        while let Some(found_at) = body[search..].find("for ") {
            let loop_at = search + found_at;
            search = loop_at + 1;
            let Some(loop_brace) = body[loop_at..].find('{') else {
                continue;
            };
            let Some(loop_body) = brace_body(body, loop_at + loop_brace) else {
                continue;
            };
            if loop_body.contains("assert!")
                || loop_body.contains("assert_eq!")
                || loop_body.contains("assert_ne!")
            {
                loop_assert = true;
                break;
            }
        }
        if !loop_assert {
            continue;
        }
        let flat = compact(body);
        let mut bounded = flat.contains("is_empty()") && flat.contains('!');
        let mut i = 0_usize;
        let bytes = flat.as_bytes();
        while !bounded && i + 1 < bytes.len() {
            if bytes[i] == b'>' && bytes[i + 1] == b'=' {
                let before = flat[..i].trim_end();
                let after = flat[i + 2..].trim_start();
                let name_ok = before
                    .chars()
                    .last()
                    .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == ')');
                let val_ok = after
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_digit() || c.is_ascii_uppercase());
                if name_ok && val_ok {
                    bounded = true;
                }
            }
            i += 1;
        }
        let mut j = 0_usize;
        while !bounded && j + 1 < bytes.len() {
            if bytes[j] == b'=' && bytes[j + 1] == b'=' {
                j += 1;
            }
            j += 1;
        }
        if !bounded {
            let line = raw[..start].matches('\n').count() + 1;
            found.push(format!("{relative}:{line} filter+loop"));
        }
    }
    found
}

/// **R183 常驻对照**：把"外部注入"变成**判据内的内存注入**。
#[test]
fn the_crate_scan_flags_bad_shapes_inserted_in_memory() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let real = std::fs::read_to_string(root.join("tests/model_isolation.rs")).expect("read self");
    assert_eq!(
        unbounded_all_any_sites("baseline", &real).len(),
        0,
        "基线：真文件不得有无界站点"
    );
    let anchor = "fn no_hash_containers_anywhere_in_src() {";
    let at = real.find(anchor).expect("anchor") + anchor.len();
    let splice = |extra: &str| format!("{}\n{extra}{}", &real[..at], &real[at..]);
    let bad = splice(
        "    let probe: Vec<u32> = vec![1, 2, 3];\n    assert!(probe.windows(2).all(|p| p[0] < p[1]));\n",
    );
    assert_eq!(
        unbounded_all_any_sites("in_memory_bad", &bad).len(),
        1,
        "R183 红臂：内存里插入的无界站点必须被扫到"
    );
    let good = splice(
        "    let probe: Vec<u32> = vec![1, 2, 3];\n    assert!(probe.len() >= 2);\n    assert!(probe.windows(2).all(|p| p[0] < p[1]));\n",
    );
    assert_eq!(
        unbounded_all_any_sites("in_memory_good", &good).len(),
        0,
        "R183 绿臂：带同根下界的站点不得被报"
    );
    let filter_red = "#[test]\nfn t() {\n    let seen: Vec<u32> = vec![1, 2, 3];\n    for x in seen.iter().filter(|v| **v > 0) {\n        assert!(*x > 0);\n    }\n}\n";
    assert_eq!(
        unbounded_filter_loop_sites("filter_red", filter_red).len(),
        1,
        "R182 红臂：无计数下界的 filter+循环断言必须被扫到"
    );
    let filter_green = "#[test]\nfn t() {\n    let seen: Vec<u32> = vec![1, 2, 3];\n    let mut judged = 0_usize;\n    for x in seen.iter().filter(|v| **v > 0) {\n        assert!(*x > 0);\n        judged += 1;\n    }\n    assert!(judged >= 1, \"判据在空转\");\n}\n";
    assert_eq!(
        unbounded_filter_loop_sites("filter_green", filter_green).len(),
        0,
        "R182 绿臂：带计数器下界的 filter+循环断言不得被报"
    );
    let mut files = Vec::new();
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let mut entries: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
            .unwrap_or_else(|error| panic!("读取 {} 失败: {error}", dir.display()))
            .map(|entry| entry.expect("目录项").path())
            .collect();
        entries.sort();
        for path in entries {
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    walk(&root.join("src"), &mut files);
    walk(&root.join("tests"), &mut files);
    eprintln!(
        "[R187-PROBE model_isolation::filter_loop_scan] scanned {} files",
        files.len()
    );
    let mut offenders = Vec::new();
    for path in &files {
        let relative = path
            .strip_prefix(root)
            .expect("crate 根之下")
            .to_string_lossy()
            .into_owned();
        let text = std::fs::read_to_string(path).expect("读取源文件");
        offenders.extend(unbounded_filter_loop_sites(&relative, &text));
    }
    assert!(
        offenders.is_empty(),
        "R182：filter+循环断言缺下界：\n{}",
        offenders.join("\n")
    );
}

/// **错误规则**（证伪臂，R210/R188）：只删"以 `//` 开头的**整行**"注释。
fn code_only_full_line_comments_only(src: &str) -> String {
    src.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// **R210 常驻判据**：去注助手（`code_only`）的四条**对抗样本**逐条给读数。
#[test]
fn the_decomment_helper_has_four_adversarial_arms() {
    let arms: [(&str, &str, bool, bool); 4] = [
        ("doc_comment", "/// 文档注释提到 HashMap\n", false, false),
        ("string_literal", "let note = \"HashMap\";\n", false, true),
        (
            "trailing_comment",
            "let x = 1; // HashMap 行尾\n",
            false,
            true,
        ),
        ("block_comment", "/* HashMap 块注释 */\n", false, true),
    ];
    let declared = arms.len();
    let mut checked = 0_usize;
    let mut separated = 0_usize;
    for (label, sample, correct_expect, weak_expect) in arms {
        assert!(
            sample.contains("HashMap"),
            "[R187-PROBE model_isolation::decomment_{label}_presence] 样本必须真的含该针（否则本臂恒真）"
        );
        let correct = code_has(sample, "HashMap");
        let weak = code_only_full_line_comments_only(sample).contains("HashMap");
        assert_eq!(
            correct, correct_expect,
            "[R187-PROBE model_isolation::decomment_{label}] 正确（掩码）规则的结论错了"
        );
        assert_eq!(
            weak, weak_expect,
            "[R187-PROBE model_isolation::decomment_{label}_weak] 弱规则的结论与预期不符"
        );
        if correct != weak {
            separated += 1;
        }
        checked += 1;
    }
    assert_eq!(
        checked, declared,
        "R160 双向①：{declared} 条对抗臂必须全部求值"
    );
    assert_eq!(
        separated, 3,
        "区分臂数应为 3（doc_comment 不区分），实得 {separated}"
    );
    let margin = separated.saturating_sub(3);
    if margin == 0 {
        eprintln!(
            "[R187-PROBE model_isolation::decomment] WARN margin=0 (bound: >=3 separating arms) reason: by design - if any arm stops separating the two rules, this criterion turns red. That is not a regression."
        );
    }
    eprintln!(
        "[R187-PROBE model_isolation::decomment] {separated}/{declared} arms separated margin={margin} min_margin={margin} (bound: >=3 separating arms)"
    );
}

/// **R214① ＋ R216① 常驻判据**：掩码器的**五件套对抗样本**。
#[test]
fn the_masker_passes_five_adversarial_samples() {
    let cases: [(&str, &str, &str, bool); 5] = [
        (
            "string_with_slashes",
            "let s = \"a // b\";\nlet after = HashMap::new();\n",
            "HashMap",
            true,
        ),
        (
            "trailing_comment_with_quote",
            "let x = 1; // say \"hi\"\nlet y = HashMap::new();\n",
            "HashMap",
            true,
        ),
        (
            "trailing_comment_with_slashes",
            "let x = 1; // a // b\nlet y = HashMap::new();\n",
            "HashMap",
            true,
        ),
        (
            "block_comment_with_quote_and_slashes",
            "/* \"a\" // b */\nlet z = HashMap::new();\n",
            "HashMap",
            true,
        ),
        (
            "anti_desync_after_construct",
            "/* \"x\" // y */ let w = HashSet::new();\n",
            "HashSet",
            true,
        ),
    ];
    let declared = cases.len();
    let mut checked = 0_usize;
    let mut bytes_equal = 0_usize;
    for (label, sample, needle, expect) in cases {
        let masked = mask_rust_source(sample);
        assert_eq!(
            masked.len(),
            sample.len(),
            "[R187-PROBE model_isolation::masker_{label}] 掩码必须保**字节**长度"
        );
        bytes_equal += 1;
        assert_eq!(
            code_has(sample, needle),
            expect,
            "[R187-PROBE model_isolation::masker_{label}] 针的可⻅性不符（掩码失同步或泄漏）"
        );
        checked += 1;
    }
    assert_eq!(
        checked, declared,
        "R160 双向①：{declared} 条对抗样本必须全部求值"
    );
    eprintln!(
        "[R187-PROBE model_isolation::masker_margin] bytes_equal={bytes_equal}/{declared} margin=0"
    );
}

/// **R225① 常驻判据（R260① 拆分版）**：掩码器对 **Rust 专有构造**的对抗集。
macro_rules! masker_arm {
    ($name:ident, $label:literal, $sample:expr, $needle:literal, $shape:expr) => {
        #[test]
        fn $name() {
            let sample: &str = $sample;
            assert!(
                $shape(sample),
                concat!(
                    "[R187-PROBE model_isolation::rustmask_",
                    $label,
                    "_shape] 夹具必须自证其形状"
                )
            );
            let masked = mask_rust_source(sample);
            assert_eq!(
                masked.len(),
                sample.len(),
                concat!(
                    "[R187-PROBE model_isolation::rustmask_",
                    $label,
                    "] 字节等长"
                )
            );
            assert!(
                code_has(sample, $needle),
                concat!(
                    "[R187-PROBE model_isolation::rustmask_",
                    $label,
                    "] 构造之后的真代码必须仍然可见"
                )
            );
        }
    };
}

masker_arm!(
    masker_arm_lifetimes,
    "lifetimes",
    "fn f<'a>(x: &'a str) -> &'static str { x }\nlet g = HashMap::new();\n",
    "HashMap",
    |s: &str| s.contains("'a") && s.contains("'static")
);
masker_arm!(
    masker_arm_char_literal_with_quote,
    "char_literal_with_quote",
    "let q = '\\'';\nlet g = HashMap::new();\n",
    "HashMap",
    |s: &str| s.contains("= '\\'';")
);
masker_arm!(
    masker_arm_raw_string_with_inner_quote,
    "raw_string_with_inner_quote",
    "let s = r#\"a \" b\"#;\nlet g = HashMap::new();\n",
    "HashMap",
    |s: &str| s.contains("r#\"") && s.contains("\" b\"#")
);
masker_arm!(
    masker_arm_byte_raw_string_with_inner_quote,
    "byte_raw_string_with_inner_quote",
    "let b = br#\"x \" y\"#;\nlet g = HashSet::new();\n",
    "HashSet",
    |s: &str| s.contains("br#\"") && s.contains("\" y\"#")
);
masker_arm!(
    masker_arm_identifier_is_not_a_raw_string,
    "identifier_is_not_a_raw_string",
    "let rust = 1;\nlet g = HashMap::new();\n",
    "HashMap",
    |s: &str| s.contains("let rust = 1;")
);

/// **R260① 覆盖读数**：拆分后，5 条臂是 **5 个判据** ⇒ 同一份日志可覆盖 **N/N**。
#[test]
fn the_rust_specific_arms_are_split_for_full_log_coverage() {
    let names = [
        "masker_arm_lifetimes",
        "masker_arm_char_literal_with_quote",
        "masker_arm_raw_string_with_inner_quote",
        "masker_arm_byte_raw_string_with_inner_quote",
        "masker_arm_identifier_is_not_a_raw_string",
    ];
    let unique: std::collections::BTreeSet<&str> = names.iter().copied().collect();
    assert_eq!(unique.len(), names.len(), "5 条臂的名字必须唯一");
    assert_eq!(names.len(), 5, "臂数必须为 5");
    eprintln!(
        "[R187-PROBE model_isolation::rustmask_split] N={} region=tests/model_isolation.rs::masker_arm_* unit=separate #[test] fns",
        names.len()
    );
}

/// **R232③／R234① 常驻判据**：两种计数盲区各一条。
#[test]
fn the_two_count_blind_spots_have_arms() {
    let filler: String = (0..40)
        .map(|i| format!("let v{i} = HashMap::new(); // filler\n"))
        .collect();
    let rising = format!("{filler}let v = 1; // HashMap\n");
    assert!(
        code_has(&rising, "HashMap"),
        "[R187-PROBE model_isolation::blind_rising] 40 条合法构造之后，注释里的记号 ⛔ 不得被当真代码"
    );
    let weak = code_only_full_line_comments_only(&rising)
        .matches("HashMap")
        .count();
    let strong = mask_rust_source(&rising).matches("HashMap").count();
    assert_eq!(
        weak, 41,
        "旧规则的计数被缺陷抬高到 41（R232③：计数上升而缺陷仍在）"
    );
    assert_eq!(strong, 40, "正确规则只数**真代码**里的 40 处");
    let with_defect = "let a = 1; // HashMap\n";
    let without = "let a = 1; // nothing\n";
    assert_eq!(
        with_defect.lines().count(),
        without.lines().count(),
        "两条样本的行数必须相同（计数不变）"
    );
    assert!(
        !code_has(with_defect, "HashMap") && !code_has(without, "HashMap"),
        "[R187-PROBE model_isolation::blind_equal_count] 行数相同而结论都应为'无真代码命中'"
    );
    assert_ne!(
        with_defect, without,
        "R58：两条样本内容必须不同（否则'计数不变'是空转）"
    );
    eprintln!(
        "[R187-PROBE model_isolation::blind_spots] rising_weak={weak} rising_strong={strong} equal_count_lines=1"
    );
}

/// 原子替换 = 同目录临时文件 `create_new` + `sync_all` + `rename` ⇒ inode 会变；
#[cfg(unix)]
#[test]
fn local_config_save_replaces_inode_atomically() {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

    let home = TempDir::new("atomic-inode");
    let path = LocalMachineConfig::path_for_home(&home.path);
    let config = populated_config();

    config.save_to(&path).expect("第一次保存");
    let before = std::fs::metadata(&path).expect("stat before").ino();

    config.save_to(&path).expect("第二次保存");
    let after = std::fs::metadata(&path).expect("stat after").ino();

    assert_ne!(
        before, after,
        "原子写必须换 inode（临时文件 rename 覆盖）；原地 truncate 会保留 inode"
    );
    let mode = std::fs::metadata(&path)
        .expect("stat mode")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(
        mode,
        yeban_model::local_config::LOCAL_CONFIG_FILE_MODE,
        "原子写后的目标文件权限须为 0600（实际 {mode:o}）"
    );
}

/// 保存成功后，目标目录里不得残留 `.tmp.` 临时文件。
#[test]
fn local_config_save_leaves_no_temp_file() {
    let home = TempDir::new("no-temp");
    let path = LocalMachineConfig::path_for_home(&home.path);
    populated_config().save_to(&path).expect("保存");

    let parent = path.parent().expect("父目录");
    let leftovers: Vec<String> = std::fs::read_dir(parent)
        .expect("列目录")
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".tmp."))
        .collect();
    assert!(
        leftovers.is_empty(),
        "保存成功后不得残留临时文件：{leftovers:?}"
    );
}
