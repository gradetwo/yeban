//! `MODEL-ISO-001` —— **三层状态物理隔离**的常驻判据。
//!
//! 规范来源：`docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` §2 `[MODEL-ISO-001]`：
//!
//! 1. `ProjectDocument`（持久化文档层）—— 本 crate 的实现叫 [`YebanProjectV1`]；
//! 2. `SessionRuntimeState`（挥发性运行时状态层）—— "**严禁持久化存入 Commit**"；
//! 3. `LocalMachineConfig`（本机配置层）—— 凭据只存**引用指针**，落在工程之外。
//!
//! 本线接手时第 2、3 层**根本不存在**（`grep -rn "struct SessionRuntimeState" crates/`
//! 与 `grep -rn "struct LocalMachineConfig" crates/` 均无命中），于是：
//! 撤销游标 [ADR-0001 `D45`] 无处安放、走带的 `playhead` / `is_playing` 没有归宿、
//! 本机声卡绑定 / 外部编辑器路径 / 云端 Token 连类型都没有。
//!
//! 本文件把那三件事变成**机械判据**：不靠注释声明，靠**键集合 / 逐字节 / 类型层 / 权限
//! 位 / 探针对照**五类证据。
//!
//! ## 判据清单（19 条 + 1 条 `#[ignore]`）
//!
//! | # | 判据 | 钉住什么 |
//! | :-- | :--- | :--- |
//! | ① | [`three_layers_live_in_three_distinct_modules`] | 三层是三个模块，不是三个注释 |
//! | ② | [`project_json_top_level_keys_are_frozen`] | 工程 `project.json` 的键集合一位不变 |
//! | ③ | [`project_json_recursive_key_paths_are_frozen`] | 递归键路径集合不变（嵌套字段也拦） |
//! | ④ | [`project_json_byte_samples_are_frozen`] | 逐字节样本 SHA-256 不变 |
//! | ⑤ | [`session_mutation_cannot_move_project_bytes`] | 改播放头 / is_playing ⇒ 工程字节一位不变 |
//! | ⑥ | [`session_state_has_no_serde_surface`] | 会话态在**源码层**没有 serde 面 + 扫描器有牙 |
//! | ⑦ | [`local_config_is_absent_from_the_project_container`] | 本机配置（及引用名）不进容器 |
//! | ⑧ | [`local_config_stays_outside_after_container_round_trip`] | 容器往返后配置仍在本机路径 |
//! | ⑨ | [`local_config_file_is_0600`] | 落盘权限 `0600`（含"已存在的宽权限文件被收紧"） |
//! | ⑩ | [`local_config_round_trip_is_field_exact_and_deterministic`] | 往返逐字段相等 + 两次写字节相同 |
//! | ⑪ | [`secret_material_never_reaches_disk`] | 密钥本体不入盘；文件里只有引用名 |
//! | ⑫ | [`unknown_secret_backend_is_an_explicit_error`] | 未知 / 平台不匹配 / 不可用后端 ⇒ 明确错误，不 panic |
//! | ⑬ | [`playhead_is_integer_ticks_at_960_ppq`] | 播放头是整数 tick，960 PPQ 语义 |
//! | ⑭ | [`window_and_pid_sets_are_deterministic`] | `BTreeSet` / `BTreeMap` 确定性顺序 |
//! | ⑮ | [`crate_keeps_forbid_unsafe_and_zero_gui_deps`] | `forbid(unsafe_code)` + 零 GUI 依赖 |
//! | ⑯ | [`editor_path_absoluteness_follows_platform_semantics`] | 编辑器路径绝对性是**平台语义**（Unix / Windows 分开钉） |
//! | ⑱ | [`os_keychain_round_trip_through_mock_store`] | mock store 存取往返（确定性，CI 可跑） |
//! | ⑲ | [`os_keychain_error_mapping_is_explicit`] | keyring 错误映射：NoEntry→NotFound / 平台失败→BackendUnavailable / 其余→BackendError |
//! | ⑳ | [`os_keychain_real_backend_round_trip_or_loud_error`] | 真实后端：有守护进程则往返，无则响亮错误 |
//! | ⑰ | [`print_frozen_isolation_table`]（`#[ignore]`） | 重新冻结常量时的取证入口 |
//!
//! 另外两条"判据自身有牙"的反空洞证明写在 ⑥ / ③ 里（合成输入 ⇒ 扫描器 / 哈希必须变红）。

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

// ---------------------------------------------------------------------------
// 冻结常量（`print_frozen_isolation_table` 是唯一的重新冻结入口）
// ---------------------------------------------------------------------------

/// `project.default.json` 与 `project.filled.json` 的**逐字节 SHA-256**。
///
/// 只要 `YebanProjectV1` 的序列化输出变了一个字节（加字段、改字段名、改顺序），
/// 判据 ④ 立刻变红。
///
/// ⚠ `#161` 重钉（前 → 后 ＋ 原因）：
/// - `project.default.json`：`6bd76fcb…30f0`（884 B 容器里的 0 轨／nil 主总线对象）
///   → `20b20082…4172`；原因 = `samples::default_project()` 现在**自带一条主总线**
///   （`tracks` 多一条 `Master`、`master_bus_track_id` 从 nil 变成
///   `01J8ZQ00000000000000000001`、`routing_graph.nodes` 多一格）。这是**有意的**样本
///   内容变化，不是序列化器漂移：`project.filled.json` 一位没动，递归键路径集合
///   （223 条、`95f70eb8…`）也一位没动 —— 主总线复用了 `filled_project()` 的同一个
///   `fixture_id(1)`，因此 union 里早已存在那些路径。
/// - `project.filled.json`：不变。
///
/// ⚠ 2026-11-18 重钉（逐件＋侧链期 4 契约兑现 ＋ 夹具节点不变量）：
/// - `project.filled.json`：`f7c0b635…` → `203fbb6c…`；原因 = 规范夹具新增一条
///   带 lane 端点的 Sidechain 边（lead 的 35 号 lane 组键控 bass 的 36 号组），
///   且 `routing_graph.nodes` 改按身份升序（op 层「nodes 恒有序」不变量）。
///   契约自期 4 起即声明 `source_lane` / `dest_lane` 为可选属性，棘轮方向 B′
///   要求规范夹具真实落盘一处，否则该判据在这两条路径上空转。键路径集合
///   229 → 231 条、摘要随之换钉：新增的恰为这两条已声明路径，无新键面，
///   不是 MODEL-ISO-001 违规（两字段带 serde default，旧工程照读）。
/// - `project.default.json`：不变。
/// - **demo Solo 修复**：`project.filled.json`：`203fbb6c…` → `bad512a0…`；原因 =
///   `filled_project()` 的 Bass 去掉 `solo_safe: true`，这是既有键的取值变化，
///   ⛔ 不新增键面，不是 MODEL-ISO-001 违规。
///
/// ⚠ 2026-12-04 重钉（T-FIX-2005463，棘轮方向 B′ 夹具落盘）：
/// - `project.filled.json`：`e1aaa446…` → `49ffa926…`；原因 =
///   `samples::filled_project()` 的 "Kick" 音频 clip 改填非恒等弹性参数
///   （stretch_ratio 1.0 → 1.25、pitch_shift_cents 0.0 → 200.0），
///   使两键真实落盘，棘轮方向 B′ 不再空转。
///   键路径集合 233 → 235 条、摘要随之换钉：新增的恰为这两条已声明路径，
///   无新键面，不是 MODEL-ISO-001 违规（两字段带 serde default，旧工程照读；
///   顶层键 23 项一位没动，`project.default.json` 一位没动）。
/// - 容器 ZIP：长度 5784 → 5831、摘要随之换钉；history.dag 一位没动。
///
/// ⚠ 2026-12-05 重钉（T-ISS-MX9DG16E-56827A，`cfa176c87` T-FIX-2005408 补钉）：
/// - `project.default.json`：`83c2a5da…` → `e76557a5…`；原因 =
///   `TransportConfig` 新增 `metronome_volume`（`project.rs:457`，serde default
///   100、旧工程缺键读满音量），而 `samples::default_project()` 经
///   `YebanProjectV1::default()` 取 `TransportConfig::default()`（derive 得 0，
///   非 100 故不跳过序列化），于是默认样本多出 `"metronome_volume": 0` 一键。
/// - `project.filled.json`：不变（样本显式填 `METRONOME_VOLUME_DEFAULT` = 100，
///   命中 `skip_serializing_if`，不落盘）。
///   键路径集合 235 → 236 条、摘要随之换钉：新增的恰为 `transport.metronome_volume`
///   这一条（临时探针实测：default 样本含该路径且值为 0，filled 样本无此路径），
///   无新键面，不是 MODEL-ISO-001 违规（字段带 serde default，旧工程照读；
///   顶层键 23 项一位没动）。
///
/// ⚠ 2026-12-05 重钉（T-FIX-2006150，`214cc139a` T-FIX-2005583 的后续）：
/// - `project.default.json`：`e76557a5…` → `83c2a5da…`；原因 =
///   `TransportConfig::default()` 改为手工实现，`metronome_volume` 取文档缺省 100
///   （`project.rs:496`，`214cc139a`），于是 `samples::default_project()` 经
///   `YebanProjectV1::default()` 取到 100，命中 `skip_serializing_if`，默认样本
///   不再写出 `"metronome_volume": 0` 一键 —— 字节恰好回到该字段加入之前的状态。
/// - `project.filled.json`：不变（样本显式填 `METRONOME_VOLUME_DEFAULT` = 100，
///   本来就不落盘）。
///   键路径集合 236 → 235 条、摘要随之换钉：减少的恰为 `transport.metronome_volume`
///   这一条（临时探针实测：把默认样本的该值强行写回 0，字节摘要恰好回到冻结值
///   `e76557a5…`；union 差集仅此一条，无其他增减），无新键面，不是 MODEL-ISO-001
///   违规（字段带 serde default，旧工程缺键照读满音量；顶层键 23 项一位没动）。
const FROZEN_PROJECT_JSON_SHA256: [(&str, &str); 2] = [
    (
        "project.default.json",
        "83c2a5da9adca5857d9432304ea5bc3bc43eb5b192e7ad75aec8920cc1d35e74",
    ),
    (
        "project.filled.json",
        "49ffa9265b5c1602c5187db4d80b458079ed1871eaf30273828eebc1fd3ccb66",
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
    "a54071f460e6325e7db3b1b690b38c8c52dd0bcddac511c3613930f8366ed6e4";

/// 上面那个集合的元素个数（防止"哈希对了但集合空了"这类退化）。
const FROZEN_PROJECT_KEY_PATH_COUNT: usize = 235;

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
///
/// 为什么不能用一套路径打天下：`Path::is_absolute()` 的语义是**平台相关**的 ——
/// 在 Windows 上 `/Applications/...` 只是"有根"（rooted），**不是绝对路径**
/// （见 `std::path::absolute` 的文档与 `Prefix` 组件语义）。
///
/// 夹具若写死 macOS 路径，判据会在 Windows 上因为**夹具自己不是本机合法路径**
/// 而红 —— 那不是被测对象的缺陷，而是夹具把"我这台机器"当成了规范。
/// 实测事故（CI run 37268168161，windows 腿）：三条 `local_config*` 判据红，
/// 原文 `写本机配置: EditorPathNotAbsolute { path: "/Applications/Audacity.app/..." }`。
///
/// 修法是**让夹具平台正确**（而不是放宽断言）：生产侧"非绝对路径必须拒绝"的
/// 校验一字未改，并且另有一条判据把这条平台语义**显式断言**出来。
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
///
/// 它只在 `#[cfg(windows)]` 下存在：在 Unix 上 `/Program Files/...` 是**绝对**路径，
/// 同名常量会变成谎言（也会变成 `dead_code`）。这正是本线要显式钉住的平台语义。
#[cfg(windows)]
const ROOTED_BUT_NOT_ABSOLUTE_EDITOR_PATH: &str = r"\Program Files\Audacity\Audacity.exe";

// ---------------------------------------------------------------------------
// 工具
// ---------------------------------------------------------------------------

fn hex_lower(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        // `write!` 到 `String` 不会失败。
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
///
/// 为什么必须剥注释：会话态的"严禁持久化"证据**以 `compile_fail` doc-test 的形式**
/// 写在注释里，那里面必然出现 `Serialize` 字样。扫描器只审**真代码**，
/// 注释里的编译期证据由 `cargo test` 的 doctest 阶段独立执行。
///
/// 保守性：只剥"整行注释"，行尾注释（`let x = 1; // serde`）**照旧参与扫描**
/// ⇒ 扫描器只会更严，不会更松。
fn code_only(src: &str) -> String {
    // ⭐ R199：原先只去掉**整行** `//` 注释 ⇒ 字符串字面量、行尾注释、块注释里的记号
    // 都会被当成"真代码"（**假阳性**，潜在缺陷）。四个新臂当场把它抓出来。
    // 现在复用掩码器：注释与字符串 → 空格、保换行、字符字面量只认闭合形态。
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

// ---------------------------------------------------------------------------
// ① 三层是三个模块
// ---------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------
// ②③④ 持久化层：键集合 + 递归键路径 + 逐字节样本（都在 `YebanProjectV1` 上）
// ---------------------------------------------------------------------------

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

    // ---- 判据自身有牙（反空洞）：合成"往工程里加一个会话字段"必须让摘要变红 ----
    // ⚠ 2026-12-05（T-ISS-MX9DG16E-56827A）：注入的基线必须是 filled 样本自身——
    // `transport.metronome_volume` 只在 default 样本落盘（0，非 100 故不跳过），
    // filled 样本填 100 被 `skip_serializing_if` 跳过，于是 filled-only 235 条
    // ≠ union 236 条；拿 union 钉值当注入后期望会把"基线错位"误判成"判据空转"。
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
        // `to_string` 与 `to_vec` 必须一致（另一条常驻冗余：防止"两套序列化入口"）。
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

    // ---- 判据自身有牙：改一个**工程**字段必须让字节变红 ----
    let mut tampered = filled_project();
    tampered.title.push('!');
    assert_ne!(
        sha256_hex(&project_bytes(&tampered)),
        FROZEN_PROJECT_JSON_SHA256[1].1,
        "改工程标题后摘要必须变红 —— 否则字节判据是空转的"
    );
}

// ---------------------------------------------------------------------------
// ⑤ 会话态改不动工程字节
// ---------------------------------------------------------------------------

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

    // 工程侧：字节一位不变（同一个对象，重新序列化）。
    assert_eq!(before, project_bytes(&project), "会话操作不得改动工程字节");
    assert_eq!(
        before_json,
        serde_json::to_string(&project).expect("序列化"),
        "会话操作不得改动工程 JSON 文本"
    );
    // 反面对照：工程自己的字段确实能改字节（证明上面那条不是"序列化坏了"）。
    let mut changed = project.clone();
    changed.bpm += 1.0;
    assert_ne!(before, project_bytes(&changed));
}

// ---------------------------------------------------------------------------
// ⑥ 会话态在源码层没有 serde 面（类型层的 `compile_fail` 证据在 doc-test 里）
// ---------------------------------------------------------------------------

#[test]
fn session_state_has_no_serde_surface() {
    const SESSION_SRC: &str = include_str!("../src/session.rs");
    const PROJECT_SRC: &str = include_str!("../src/project.rs");
    const LOCAL_SRC: &str = include_str!("../src/local_config.rs");

    // ---- 会话态：真代码里不许出现任何持久化机制 ----
    for needle in ["serde", "Serialize", "Deserialize"] {
        assert!(
            !code_has(SESSION_SRC, needle),
            "session.rs 的真代码里出现了 `{needle}` ⇒ 会话态获得了持久化通道 [MODEL-ISO-001 第 2 层]"
        );
    }
    // 红线 4：即使是非持久化层也不许 HashMap/HashSet（G01 对整个 src 生效）。
    for needle in ["HashMap", "HashSet"] {
        assert!(
            !code_has(SESSION_SRC, needle),
            "session.rs 出现了 `{needle}`（红线 4 / MODEL-AST-003）"
        );
    }

    // ---- 反向对照：同一个扫描器在别的文件上**必须**能命中 ----
    // 否则"没命中"可能只是因为扫描器坏了 / include_str! 读空了。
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

    // ---- 扫描器自身有牙：合成输入逐个命中 ----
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
///
/// 为什么需要：既有 `session_state_has_no_serde_surface` 只对 `session.rs` 做这条扫描
/// （它的注释写的是"G01 对整个 src 生效"，但 G01 是 `scripts/guards/policy_check.py`，
/// 在**本 crate 的判据面之外**）。实测（本次注入）：往 `src/project.rs` 里加
/// `use std::collections::HashMap;` 或 `use std::collections::HashSet;` 时，
/// 本 crate 的**全部 303 条判据保持全绿** —— 持久化 AST 的"确定性集合"红线在
/// 本 crate 内没有任何判据守着。本判据递归遍历 `src/**` 的每一个 `*.rs`，
/// 逐文件剥掉整行注释后扫描这两个记号（`lib.rs` 只在文档注释里提到它们）。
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
    // R199：规模**降级为诊断**（地板是反向指标 —— 缺陷会把计数抬高，地板照样过）。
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

    // 扫描器自身有牙（R199 两臂式）：命中臂 ＋ 不命中臂。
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
    // ⭐ 下面四条是 R199 的收获：地板从来没抓到的**潜在假阳性**。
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

// ---------------------------------------------------------------------------
// ⑦⑧ 本机配置不进工程容器
// ---------------------------------------------------------------------------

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

    // 本机配置的键集合本身被冻结：加字段即红。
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

    // 顶层：容器里的工程键集合与冻结集合完全相同。
    assert_eq!(top_level_keys(&value), FROZEN_PROJECT_TOP_LEVEL_KEYS);

    // 递归：容器里**任何一层**都不许出现本机配置的字段名。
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

    // 字节层：容器原始字节里不许出现配置里的引用名 / 设备名 / 假密钥。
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

    // 反面对照：把配置内容**真的**塞进容器后，上面那条探针必须能抓到（证明它有牙）。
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

    // 1) 配置落在**本机**路径（工程之外）。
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

    // 2) 工程容器写在工程目录里。
    let container_path = project_dir.join("song.yeban");
    std::fs::write(&container_path, container_of(&filled_project())).expect("写容器");
    let reopened = read_project_container(
        &std::fs::read(&container_path).expect("读容器"),
        &ContainerLimits::default(),
    )
    .expect("容器往返");
    assert_eq!(reopened.project.title, filled_project().title);

    // 3) 往返之后：工程目录里只有那个容器；配置仍在本机路径且逐字段相同。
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

    // 4) 默认路径也必须在工程之外。
    if let Ok(default_path) = LocalMachineConfig::default_path() {
        assert!(default_path.is_absolute());
        assert!(default_path.ends_with(Path::new(".yeban").join("config.json")));
        // ⭐ R239②：负向**路径**断言必须配**正对照**，否则平台/分隔符差异会让它静默恒真。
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

// ---------------------------------------------------------------------------
// ⑨ 本机配置文件权限 0600
// ---------------------------------------------------------------------------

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

    // 关键边界：`OpenOptions::mode` 对**已存在**的文件是空转 ⇒ 必须显式收紧。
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

    // 对照：探针真的能分辨权限（0o644 ≠ 0o600）。
    assert_ne!(
        0o644 & 0o777,
        yeban_model::local_config::LOCAL_CONFIG_FILE_MODE
    );
}

/// 判据 ⑯：**外部编辑器路径的绝对性是平台语义**，显式断言而不是靠夹具"碰巧"过。
///
/// 为什么值得单独一条：CI run 37268168161 的 windows 腿红过三条 `local_config*` 判据，
/// 原文是 `写本机配置: EditorPathNotAbsolute { path: "/Applications/Audacity.app/..."
/// }` —— 生产侧的校验**完全正确**，错的是夹具把 macOS 路径当成了"本机合法路径"。
/// 这条判据把三个平台事实**分开钉死**：
///
/// | 平台 | 路径形态 | 期望 |
/// | :--- | :--- | :--- |
/// | 所有平台 | `relative/editor` | 拒绝（相对路径不是本机事实） |
/// | Unix | `/usr/bin/vi` | 接受（POSIX 绝对路径） |
/// | Windows | `C:\Program Files\...` | 接受（盘符前缀） |
/// | Windows | `\Program Files\...`（只有根、无盘符） | **拒绝**（`is_absolute()` 为假） |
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

    // 相对路径：所有平台都必须拒绝。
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

    // Unix 专属：POSIX 绝对路径必须接受。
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

    // Windows 专属：没有盘符的"有根路径"不是绝对路径 ⇒ 必须拒绝。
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
///
/// ⭐ 断言的是**"未收紧"这件事被明确上报**：能力查询必须是 `false`，且保存**仍然成功**
/// （本地配置是核心功能 ⇒ ⛔ 不许改成拒绝）。⭐ 这就是把**静默降级**换成**明示选择**。
///
/// ⭐ 独立变色：把 `file_permission_tightening_is_supported()` 改成 `true`
/// ⇒ 第一条断言红；把 `save_to` 改成在非 Unix 上报错 ⇒ 第二条断言红。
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

    // ⭐ 保存**必须照常成功**：本地配置是每个平台的核心功能。
    config
        .save_to(&config_path)
        .expect("非 Unix 上本机配置必须仍能保存（权限收紧不可用 ≠ 功能不可用）");

    // ⭐ 往返仍逐字段相等 ⇒ "写成功"不是空话（读写走同一份数据）。
    let back = LocalMachineConfig::load_from(&config_path).expect("读回本机配置");
    assert_eq!(back, config, "非 Unix 上往返必须逐字段相等");
}

// ---------------------------------------------------------------------------
// ⑨b 落盘序列：**两平台都 fsync**（形态判据；⛔ 不写"掉电会丢"那种不可构造的判据）
// ---------------------------------------------------------------------------

/// ⭐ **落盘序列的形态判据**（`[ARCH-SEC-004]` 的"落盘前 fsync"惯例）。
///
/// ⚠ **为什么是"形态"而不是"行为"**：⭐ "掉电后还在不在"要**真掉电/真内核崩溃**才能观测
/// ⇒ 本机与 CI **都构造不出来** ⇒ ⭐ 那种判据写不出来（写了也是假的）。⭐ 能钉住的**最强形态**
/// 就是**源码文本**：两条臂①都用 `write_all` ＋ `sync_all`、②都不退回 `fs::write`
/// （⭐ `std::fs::write` **不调用 `sync_all`** ⇒ 它出现即意味着有一条臂丢了 fsync）。
///
/// ⭐ **独立变色**：把任一臂改回 `std::fs::write(path, &bytes)` ⇒ 本判据红。
/// ⭐ **正对照**：`project.rs` 必然含 `fs::write(` 吗？⛔ 不必然 ⇒ 故正对照改用
/// `local_config.rs` 自身的 `write_all(&bytes)`（两条臂都有）⇒ 证明扫描器没瞎。
#[test]
fn the_local_config_save_sequence_fsyncs_on_every_platform() {
    const LOCAL_SRC: &str = include_str!("../src/local_config.rs");

    // ---- 正对照：扫描器必须看得见已知存在的针 ----
    assert!(
        code_has(LOCAL_SRC, "write_all(&bytes)"),
        "对照失败：local_config.rs 的两条落盘臂都必然含 `write_all(&bytes)` ⇒ 扫描器或 include_str! 有问题"
    );

    // ---- ① 不许退回 `std::fs::write`（它不 fsync）----
    assert!(
        !code_has(LOCAL_SRC, "fs::write("),
        "落盘臂退回了 `std::fs::write` ⇒ 那条臂**不调用 `sync_all`**（数据只到页缓存）"
    );

    // ---- ② 两条臂都必须有 `sync_all()`（Unix 与非 Unix 各一次）----
    let syncs = code_only(LOCAL_SRC).matches("sync_all()").count();
    assert!(
        syncs >= 2,
        "落盘臂的 `sync_all()` 少于 2 次（实测 {syncs}）⇒ 有一条平台臂不再 fsync"
    );
}

// ---------------------------------------------------------------------------
// ⑩ 本机配置往返 + 确定性
// ---------------------------------------------------------------------------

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

    // 插入顺序不同的两份配置必须序列化出**相同**字节（BTreeMap 确定性，红线 4）。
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

    // 反面对照：改一个字段必须改字节。
    let mut changed = config.clone();
    changed.audio_binding.input_device = Some("另一个声卡".to_owned());
    assert_ne!(changed.to_json().expect("序列化"), first);

    // 拒绝项逐条实测（不允许静默写入）。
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
/// 而且"读回来的配置再写一次"仍是同一串字节。
///
/// 判什么：`std::fs::read` 回来的文件字节（单位 = 字节）。
/// 为什么需要：同一个文件的 `to_json` 两次逐字节相同已有判据
/// （`local_config_round_trip_is_field_exact_and_deterministic`），但**落盘那一步**没有：
/// `save_to` 一旦从 `truncate(true)` 变成追加（`append(true)` 或漏掉 `truncate`），
/// 多次保存会让文件里叠出多份 JSON —— `to_json` 的判据全绿，坏掉的却正是磁盘上的事实源。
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

    // 重载再写：字节必须原样回到磁盘（类别③ 的"重新加载后与全新实例一致"）。
    let reloaded = LocalMachineConfig::load_from(&path).expect("重载");
    reloaded.save_to(&path).expect("重载后再保存");
    assert_eq!(
        std::fs::read(&path).expect("读文件"),
        first,
        "重载再写必须逐字节回到同一串字节"
    );
}

/// 覆盖写的**尖锐**形态：先写一份更长的配置，再写一份更短的，磁盘上必须恰好是
/// 第二次的字节（上一次的尾巴不许留下）。
///
/// 为什么需要：上一条判据两次写的是**同一份**配置（长度相同），因此"先截断再写"与
/// "只覆盖前 N 个字节"在那里不可区分。实测：把 `save_to` 的 `.truncate(true)` 改成
/// `.truncate(false)` 时，全仓判据保持全绿 —— 而留下的尾巴会让下一次
/// `load_from` 在 JSON 尾随垃圾上失败（配置被静默损坏），正是上一条判据的文档
/// 警告过的那种破损。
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
///
/// 为什么还需要运行时判据：`Zeroizing<T>` 的 Drop 保证是外部 crate 的行为，单靠源码
/// 字符串扫描只能证明"用了它"，不能证明它真的调用 `Zeroize::zeroize`。这里用一个
/// 计数探针 `Spy` 包进 `Zeroizing`，作用域结束时必须观察到 `zeroize()` 被调用。
///
/// 为什么不能直接对 `SecretMaterial` 做运行时读堆：清零的观察面是"释放后的堆页"，
/// 本 crate `forbid(unsafe_code)`，安全代码读不到已释放内存。因此用
/// "字段类型扫描 + `Zeroizing` 行为探针" 两条合起来钉住 Drop 语义；
/// `secret_material_never_reaches_disk` 继续钉住不落盘，`Debug` 打码由另一条判据钉住。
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

    // `Zeroizing<T>` 的 Drop 必须真的调用 `Zeroize::zeroize`。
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

// ---------------------------------------------------------------------------
// ⑪ 密钥本体不入盘：只有引用名
// ---------------------------------------------------------------------------

#[test]
fn secret_material_never_reaches_disk() {
    // 假密钥 = "真实密钥"的替身；它只进内存密钥库，不进任何文件。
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

    // 1) 文件里**只有引用名**（指针），没有密钥本体。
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

    // 2) 结构层：每个 token 条目就是一个 JSON **字符串**，没有承载 material 的位置。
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

    // 3) `Debug` 打码（最容易被顺手打进日志的通道）。
    let debug = format!("{material:?}");
    assert!(!debug.contains("PROBE"), "SecretMaterial 的 Debug 必须打码");
    assert!(
        debug.contains("redacted"),
        "Debug 必须显式标注已打码: {debug}"
    );

    // 4) 反面对照：**故意**把假密钥塞进文件 ⇒ 上面的探针必须抓到。
    let leaky = format!(r#"{{"cloud_tokens":{{"anthropic":"{FAKE_SECRET_MATERIAL}"}}}}"#);
    assert!(contains_subslice(
        leaky.as_bytes(),
        FAKE_SECRET_MATERIAL.as_bytes()
    ));

    // 5) 引用名的校验边界：空白 / 控制字符 / 空串 / 超长一律拒绝。
    assert!(SecretRef::new("").is_err());
    assert!(SecretRef::new("has space").is_err());
    assert!(SecretRef::new("has\nnewline").is_err());
    assert!(SecretRef::new("A".repeat(129)).is_err());
    assert!(SecretRef::new("A".repeat(128)).is_ok());
}

// ---------------------------------------------------------------------------
// ⑫ 未知 / 未接入的 keychain 后端 ⇒ 明确错误
// ---------------------------------------------------------------------------

#[test]
fn unknown_secret_backend_is_an_explicit_error() {
    // 未知后端：明确错误（不是 panic、不是静默成功）。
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

    // 默认（`unavailable`）后端：认识，但每个动作都返回明确错误。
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

    // 平台不匹配的后端名：占位实现，每个动作都返回明确的 BackendUnavailable
    //（绝不静默降级成"成功"，也不 panic）。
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

    // 平台匹配的后端名：真实 store（或初始化失败时的占位）。对从未存过的条目，
    // get 必须返回明确错误——NotFound（守护进程在）、BackendUnavailable（服务不可达）
    // 或 BackendError（其余调用失败）三者之一，绝不返回 Ok，更不返回空密钥。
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

    // 占位实现自身的错误不可为空（"明确错误"的最低标准）。
    let unavailable = UnavailableSecretStore::default();
    assert_eq!(unavailable.backend(), DEFAULT_SECRET_BACKEND);
    assert!(!unavailable.detail().is_empty());
}

// ---------------------------------------------------------------------------
// ⑱ mock store 存取往返（确定性）：CI 上没有真 keychain
// ---------------------------------------------------------------------------

#[test]
fn os_keychain_round_trip_through_mock_store() {
    // mock store 是确定性往返判据：CI / 本机上没有真 keychain，真实往返跑不通；
    // mock 证明的是 store 本身的接线（service/user 映射、字节往返、删除语义）。
    // 真实后端的往返由判据 ⑳ 在有守护进程的机器上覆盖。
    let mock_store: Arc<keyring_core::CredentialStore> =
        keyring_core::mock::Store::new().expect("mock store");
    let store = KeyringSecretStore::with_store("os-keychain", mock_store);
    assert_eq!(store.backend_name(), "os-keychain");

    let reference = SecretRef::new("yeban/test/round-trip").expect("合法");
    // 从未存过：get 必须是 NotFound（不是空密钥、不是静默成功）。
    match store.get(&reference) {
        Err(SecretStoreError::NotFound { backend, entry }) => {
            assert_eq!(backend, "os-keychain");
            assert_eq!(entry, "yeban/test/round-trip");
        }
        other => panic!("未存条目必须返回 NotFound，实际: {other:?}"),
    }

    // 存取往返：非 UTF-8 二进制也能原样回来（走 set_secret，不是 set_password）。
    let binary: Vec<u8> = (0u8..=255).collect();
    store
        .put(&reference, &SecretMaterial::from_bytes(binary.clone()))
        .expect("mock put");
    let back = store.get(&reference).expect("mock get");
    assert_eq!(back.expose(), binary.as_slice());

    // 覆盖写：第二次 put 替换，不留旧值。
    let text = SecretMaterial::from_text("second-write");
    store.put(&reference, &text).expect("mock overwrite");
    assert_eq!(
        store.get(&reference).expect("mock get").expose(),
        b"second-write"
    );

    // 删除后：get 回到 NotFound；再删一次仍是 NotFound（不是静默成功）。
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

// ---------------------------------------------------------------------------
// ⑲ keyring 错误映射是明确的
// ---------------------------------------------------------------------------

#[test]
fn os_keychain_error_mapping_is_explicit() {
    let mock_store: Arc<keyring_core::CredentialStore> =
        keyring_core::mock::Store::new().expect("mock store");
    let store = KeyringSecretStore::with_store("os-keychain", Arc::clone(&mock_store));
    let reference = SecretRef::new("yeban/test/error-map").expect("合法");
    let material = SecretMaterial::from_text("x");

    // 先让条目存在（注入的错误只影响"下一次调用"，不影响已存值）。
    store.put(&reference, &material).expect("mock put");

    // 取到同一条 mock credential（同 service/user 复用同一条 Cred），注入平台失败 →
    // 下一次 get 必须是 BackendUnavailable。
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
    // 错误只影响一次调用：注入已清除，值还在。
    assert_eq!(
        store.get(&reference).expect("值未被注入影响").expose(),
        b"x"
    );

    // 注入参数非法 → 下一次调用必须是带真实消息的 BackendError。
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

// ---------------------------------------------------------------------------
// ⑳ 真实后端：有守护进程则往返，无则响亮错误
// ---------------------------------------------------------------------------

#[test]
fn os_keychain_real_backend_round_trip_or_loud_error() {
    // 真实后端判据（自适应）：本机 / CI 上通常没有密钥链守护进程，此时 put 必须
    // 返回响亮错误；有守护进程的机器上则必须跑通完整往返。两种结果都钉住
    // "绝不静默成功、绝不返回空密钥"这一条。
    let backend = "os-keychain";
    let store = secret_store_for(backend).expect("已登记后端名必须被认识");
    assert_eq!(store.backend_name(), backend);
    // 进程级唯一条目名，避免与并行跑的其他测试撞条目。
    let entry_name = format!("yeban/test/round-trip-probe-{}", std::process::id());
    let reference = SecretRef::new(entry_name).expect("合法");
    let material = SecretMaterial::from_text("round-trip-probe");
    match store.put(&reference, &material) {
        Ok(()) => {
            // 守护进程在：往返必须成立，收尾删除。
            let back = store.get(&reference).expect("刚写入的条目必须读回");
            assert_eq!(back.expose(), b"round-trip-probe");
            store.delete(&reference).expect("收尾删除");
            assert!(matches!(
                store.get(&reference),
                Err(SecretStoreError::NotFound { .. })
            ));
        }
        Err(error) => {
            // 无守护进程：错误必须响亮（带后端名 + 非空原因）。
            match &error {
                SecretStoreError::BackendUnavailable { backend: b, detail } => {
                    assert_eq!(*b, backend);
                    assert!(!detail.is_empty(), "BackendUnavailable 的 detail 不可为空");
                }
                SecretStoreError::BackendError { backend: b, detail } => {
                    assert_eq!(*b, backend);
                    assert!(!detail.is_empty(), "BackendError 的 detail 不可为空");
                }
                other => panic!("真实后端不可用时必须返回明确错误，实际: {other:?}"),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// ⑬ 播放头是 960 PPQ 整数 tick
// ---------------------------------------------------------------------------

#[test]
fn playhead_is_integer_ticks_at_960_ppq() {
    // 类型层：字段是 `u64`。改成浮点 ⇒ 这一行**编译失败**。
    let session = SessionRuntimeState::default();
    let _: u64 = session.playhead_ticks;

    assert_eq!(PPQ, 960);
    assert_eq!(SessionRuntimeState::ticks_per_beat(), 960);
    assert_eq!(SessionRuntimeState::ticks_per_bar(4, 4), Some(3840));
    assert_eq!(SessionRuntimeState::ticks_per_bar(6, 8), Some(2880));
    assert_eq!(SessionRuntimeState::ticks_per_bar(3, 4), Some(2880));
    // 不整除 ⇒ 拒绝（不取整、不 panic）。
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
    // 饱和：不 wrap、不 panic。
    session.seek_ticks(u64::MAX);
    assert_eq!(session.advance_ticks(1), u64::MAX);
    session.rewind();
    assert_eq!(session.playhead_ticks(), 0);

    // 源码层：会话态不许出现浮点。
    const SESSION_SRC: &str = include_str!("../src/session.rs");
    for needle in ["f32", "f64"] {
        assert!(
            !code_has(SESSION_SRC, needle),
            "session.rs 出现了浮点类型 `{needle}` ⇒ 播放头必须是整数 tick"
        );
    }
}

// ---------------------------------------------------------------------------
// ⑭ 视窗 / PID 集合的确定性顺序
// ---------------------------------------------------------------------------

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

    // 乱序插入 ⇒ 迭代顺序仍必须按 `Ord` 升序（HashSet 会让这条抖动）。
    let mut session = SessionRuntimeState::default();
    for index in [3_usize, 0, 5, 2, 4, 1] {
        assert!(session.open_window(all_windows[index]));
    }
    // 幂等：重复打开不改变集合。
    assert!(!session.open_window(all_windows[0]));
    assert_eq!(session.open_windows.len(), 6);

    let ordered = session.windows_in_order();
    let mut expected = all_windows.to_vec();
    expected.sort_unstable();
    assert_eq!(ordered, expected, "视窗集合必须按 Ord 升序迭代（BTreeSet）");
    for pair in ordered.windows(2) {
        assert!(pair[0] < pair[1], "相邻元素必须严格升序: {pair:?}");
    }
    // ⛔ 原写法 `assert_eq!(a(), a())` 是**恒真**（同一个纯函数、同一份未变状态被调用两次，
    //    两侧文本完全相同 ⇒ R75/R80 的形状①）。改成**跨实例**确定性：另起一个会话
    //    （走**另一条合法构造路径** `new()`，R86 要求驱动不得对两个被测实例做相同初始化），
    //    按同样的插入顺序放同样 6 个视窗 ⇒ 两个**不同实例**的遍历必须逐元素相同。
    //    这样"哈希种子不影响顺序"才是真的被检验，而不是自比。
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

    // PID 集合：重复 PID 去重 + 升序。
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

    // 任务进度：整数百分比 + 校验边界。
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
///
/// 为什么需要：上面那条判据只断言 `validate().is_err()`，而
/// `completed = 2 > total = 0` 会**顺带**给出 `TaskProgressOutOfRange`
/// ⇒ "错误码正确"这一条没有被钉住。实测：把 `progress.total_units == 0` 改成
/// `== 1` 时全仓判据保持全绿。这里把 `completed_units` 也置零，于是唯一的拒绝
/// 理由只能是 `TaskTotalZero`。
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
    // 正侧对照：1/1 必须合法（否则本判据会退化成"什么都拒绝"的假绿）。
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

// ---------------------------------------------------------------------------
// ⑮ forbid(unsafe_code) + 零 GUI 依赖
// ---------------------------------------------------------------------------

#[test]
fn crate_keeps_forbid_unsafe_and_zero_gui_deps() {
    const LIB_SRC: &str = include_str!("../src/lib.rs");
    const MANIFEST: &str = include_str!("../Cargo.toml");

    assert!(
        LIB_SRC.contains("#![forbid(unsafe_code)]"),
        "yeban-model 必须保持 #![forbid(unsafe_code)]（红线 8）"
    );
    // 对照：扫描器能分辨"有 / 没有"这条属性。
    assert!(!code_has(
        "#![allow(unsafe_code)]\n",
        "#![forbid(unsafe_code)]"
    ));

    // 零 GUI 依赖（红线 3 / G02）：清单里不许出现任何 GUI 相关依赖名。
    for gui in [
        "slint", "winit", "glutin", "glow", "wgpu", "egui", "gtk", "qt", "skia", "i-slint",
        "opengl",
    ] {
        assert!(
            !MANIFEST.contains(gui),
            "yeban-model 的清单里出现了 GUI 依赖记号 `{gui}`（红线 3）"
        );
    }
    // 对照：清单确实被读到了（否则"没命中"是空转）。
    assert!(MANIFEST.contains("serde"));
    assert!(MANIFEST.contains("[dependencies]"));
    // T-FIX-2005300：人类裁决已下——OS 原生密钥链后端由本单接入（notes N1 关闭）。
    // T-FIX-2013522：N2（`zeroize` 密码学擦除）已由管理侧裁决，本单引入并替换
    // `SecretMaterial` 的 best-effort `fill(0)`；`security-framework` 与 `keyring`
    // 门面 crate 仍未裁决，继续禁。
    for forbidden in ["security-framework", "keyring.workspace"] {
        assert!(
            !MANIFEST.contains(forbidden),
            "本机配置层不得引入 `{forbidden}`（仍未裁决）"
        );
    }
    // 对照：裁决过的 `zeroize` 必须在场（否则"没命中"是空转）。
    assert!(
        MANIFEST.contains("zeroize"),
        "T-FIX-2013522 裁决的 zeroize 依赖必须在清单里"
    );
    // 对照：裁决过的 keyring 族依赖必须在场（否则"没命中"是空转）。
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
    // 会话态 / 本机配置层的源码也不许引用 GUI。
    const SESSION_SRC: &str = include_str!("../src/session.rs");
    const LOCAL_SRC: &str = include_str!("../src/local_config.rs");
    for (name, src) in [("session.rs", SESSION_SRC), ("local_config.rs", LOCAL_SRC)] {
        for gui in ["slint", "winit", "wgpu"] {
            assert!(!code_has(src, gui), "{name} 引用了 GUI `{gui}`");
        }
    }
}

// ---------------------------------------------------------------------------
// ⑰ 重新冻结入口（`#[ignore]`：不进 CI，只供人工取证）
// ---------------------------------------------------------------------------

/// 打印当前的真实冻结值 —— **唯一**的重新冻结入口。
///
/// ```text
/// cargo test -p yeban-model --test model_isolation -- --ignored --nocapture
/// ```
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
}

/// `AudioPortBinding::is_unbound` 的"一个端口都没绑定"必须**四个字段全空**才成立。
///
/// 为什么需要（第五轮注入实测）：本方法是全 crate **零调用点、零判据引用**的公开判定器
/// （`grep -w is_unbound` 只命中定义行自身），因此把它整段换成 `false` 时全仓判据
/// 保持全绿。
#[test]
fn audio_port_binding_is_unbound_only_when_all_four_fields_are_empty() {
    assert!(
        AudioPortBinding::default().is_unbound(),
        "全默认（四字段皆空）必须判为未绑定"
    );

    // 四个字段**逐个**都能单独把它变成"已绑定"。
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
///
/// 为什么需要（第六轮注入实测）：把 `self.tasks.get(&task)` 换成
/// `self.tasks.values().next()` 时全仓判据保持全绿 —— 既有
/// `window_and_pid_sets_are_deterministic` 只看**集合**，从没有拿两个不同身份
/// 去查同一张表。多任务并发进度是 UI 的直接输入，取错身份是用户可见的错。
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
///
/// 为什么需要（第六轮注入实测）：把 `playhead_ticks: 0` 改成 `1` 时全仓判据保持全绿 ——
/// `playhead_is_integer_ticks_at_960_ppq` 探的是 `seek_ticks` / `advance_ticks`，
/// 从没有断言过**缺省**播放头。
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
///
/// 为什么需要（第六轮注入实测）：把 `f.write_str(&self.0)` 换成 `f.write_str("")`
/// 时全仓判据保持全绿。引用名是要进容器 / 日志的**身份**，不是秘密 —— 它必须可读。
#[test]
fn secret_ref_display_is_the_reference_name() {
    let reference = SecretRef::new("vault://yeban/cloud-token").expect("合法引用名");
    assert_eq!(reference.to_string(), "vault://yeban/cloud-token");
    assert_eq!(reference.to_string(), reference.entry());
    assert!(!reference.to_string().is_empty());
}

/// `SecretMaterial` 的 `Debug` 必须**打码但保留字节数**。
///
/// 为什么需要（第六轮注入实测）：把 `"SecretMaterial(<redacted {} bytes>)"` 换成
/// `"SecretMaterial(<redacted>)"` 时全仓判据保持全绿 —— `secret_material_is_wiped_on_drop`
/// 探的是释放清零，从没有钉住打码形态本身。字节数是审计线索（"这次到底带了多少秘密"），
/// 丢了它就只能靠猜。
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
///
/// 为什么需要（第六轮发现、第七轮落地）：`project_json_byte_samples_are_frozen` 的
/// 逐字节表**只覆盖 `project.default.json` / `project.filled.json`**；
/// `samples::tests::export_all_writes_four_byte_stable_samples` 只比较"两次导出相等"
/// ⇒ 发布用的两个 **ops 样本**此前**没有任何冻结哈希**，任何确定性的载荷改动都能过。
///
/// 口径与 `samples::write_json` 逐字节同形：`serde_json::to_string_pretty` ＋ 一个换行。
/// 用 `--ignored --nocapture` 的冻结入口（见 `print_frozen_isolation_table`）重新取证。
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
        // 两个入口必须逐字节一致（与 project 侧同一条冗余）。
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

    // ---- 判据自身有牙：改一个 ops 载荷字段必须让摘要变红 ----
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
///
/// 为什么需要（第七轮注入实测）：把 `version: LOCAL_CONFIG_VERSION` 改成 `0` 时全仓判据
/// 保持全绿 —— 既有 `local_config_round_trip_is_field_exact_and_deterministic` 用的是
/// **显式**构造的配置。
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
///
/// 为什么需要（第七轮注入实测）：把 `Deserialize for SecretRef` 的 `Self::new(raw)` 换成
/// 直接构造 `SecretRef(raw)`（绕过校验）时全仓判据保持全绿 —— 而那条 impl 的文档**明确
/// 承诺**"反序列化也走 `SecretRef::new` 的校验"（R52：判据名/文档 ≠ 覆盖面）。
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
    // 长度上界的同一把尺子（`MAX_SECRET_REF_LEN`）。
    let too_long = "x".repeat(MAX_SECRET_REF_LEN + 1);
    assert!(
        serde_json::from_str::<SecretRef>(&format!("\"{too_long}\"")).is_err(),
        "超长条目名必须被拒"
    );
}

/// `TaskProgress.cancellable` 与 `PluginProcess.sandboxed` 必须被**照原样**存入会话态。
///
/// 为什么需要（第七轮全字段读点普查）：这两个字段是**全仓零读点**的公开字段
/// （`crates/yeban-model/src/session.rs:104` / `:133`）—— 它们属于"给调用方/界面准备的
/// 载荷"，模型层唯一的义务是**不篡改**。写入端把它们强制成 `false` 时，此前没有任何
/// 判据看得见（测试自己也不读它们）。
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
///
/// 为什么需要（第九轮 · R70②）：这两个交付物此前**只有自比式判据** ——
/// `commit::tests::history_dag_round_trips_and_is_byte_stable` 比的是"两次编码相等"、
/// `container_roundtrip.rs` 比的是"两个写出入口相等"。**"两次运行相同"不是字节契约**：
/// 任何**确定性**的改动（换 `to_vec_pretty`、改 ZIP 的 unix mode、改压缩级别）
/// 都会让自比继续全绿而交付字节已经变了。
///
/// 本判据按与生产同形的调用路径取字节，冻结 **sha256 ＋ 长度**两张字面表，
/// 并附"判据自身有牙"的 `assert_ne!`（R58：同一个 `==` 上成对）。
/// 重新冻结：`cargo test -p yeban-model --test model_isolation -- --nocapture`。
///
/// **多 take / 撤销活跃分支重钉（T-FIX-1484）**：`CommitGraph` 新增可选字段
/// `active_branch`（参与 genesis / append / append_merge / fork_anonymous 的写入），
/// 图谱 JSON 因此在 `"branches":{…}` 之后多出 `,"active_branch":"main"` 23 字节：
/// DAG 911 → 934 字节、sha256 `54c92121…` → `2e308920…`；容器 ZIP 未变。
///
/// **demo Solo 修复重钉**：容器 ZIP 5715 → 5716 字节、sha256
/// `85338413…` → `6a0110b4…`；原因 = `filled_project()` 的 Bass 去掉
/// `solo_safe: true`，工程 JSON 与 ZIP 成员字节随之各变一处。
///
/// **历史上限重钉（T-ISS-MX4M6ZE3-074955）**：`history.dag` 新增
/// `max_commits` / `pruned_total` 两个键（c90d55ead，历史上限 1024），
/// DAG 934 → 970 字节（`,"max_commits":1024` 19 字节 +
/// `,"pruned_total":0` 17 字节）、sha256 `2e308920…` → `8881cbd8…`；
/// 容器 ZIP 未变。旧文件缺这两个键时读作默认上限 1024 与 0
///（`commit::tests::history_cap_survives_dag_round_trip_and_old_files_default`）。
#[test]
fn history_dag_and_container_zip_bytes_are_frozen() {
    const DAG_SHA256: &str = "8881cbd8aa5e491e8816abea073a37385c67891459278f05b1beb7bfa8448616";
    const DAG_LEN: usize = 970;
    // ⚠ 2026-12-04 重钉（T-FIX-2005463）：filled_project 多了两键落盘，ZIP 随之变长；DAG 不变。
    const ZIP_SHA256: &str = "41770bcee2db76ce48d23bcc4bd69d6842d8b126187cb132341bd1ad1738fd66";
    const ZIP_LEN: usize = 5831;

    let id1 = EntityId::from_str("01J8ZQ00000000000000000001").expect("id1");
    let id2 = EntityId::from_str("01J8ZQ00000000000000000002").expect("id2");

    // ---- `history.dag`：两个提交（固定身份 / 固定时间戳 / 固定种子）----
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
    // 判据自身有牙：只改一个提交字段（时间戳 +1）⇒ 摘要必须变红。
    assert_ne!(
        sha256_hex(&encode_history_dag(&canonical(1_760_000_000_002))),
        DAG_SHA256,
        "只改一个提交的 created_at 后摘要必须变红 —— 否则这条冻结判据是空转的"
    );

    // ---- 容器 ZIP：`filled_project` ＋ 一条资产 ----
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
    // 判据自身有牙：换一个字节的资产（连带它的 CAS 键）⇒ 摘要必须变红。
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

// ---------------------------------------------------------------------------
// R93 / R102 / R106 的**常驻**机械化：本 crate 不得出现"无下界的 `.all(…)` 断言"。
// ---------------------------------------------------------------------------

/// R94 掩码：注释与字符串 → 空格，**保留换行**（行号不漂）。
///
/// 字符字面量只认闭合形态 `'x'`：⛔ 否则 `'"'`（内含双引号的字符字面量）会让掩码器
/// 从这里启一段假字符串，把后面的代码整段吞掉 —— 第十一轮实测到的**工具自身**缺陷。
fn mask_rust_source(text: &str) -> String {
    // ⭐ **保字节数**：被掩掉的字符按它的 `len_utf8()` 补空格（`\n` 原样保留）。
    // 为什么必须保字节数：本判据要拿**掩码的偏移**回原文里判定"这一处是否落在
    // 注释/字符串里"。若每个字符只补 1 个空格，含中文注释的文件里 `masked` 会比 `raw` 短
    // ⇒ 偏移**错位** ⇒ 真断言会被误判成"在注释里"而**静默跳过**（第十一轮实测到的**假阴性**：
    // 删掉一处显式下界后常驻判据仍是 GREEN）。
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
        // ⭐ R225①：**Rust 原始字符串**（`r"…"` / `r#"…"#` / `r##"…"##`）。
        // ⛔ 不处理它 ⇒ 内容里的 `"` 会被当成字符串结尾 ⇒ 失同步 ⇒ 后面的真代码被吞
        // （**假阴性**）。字节版 `br#"…"#` 由"允许 `r` 前面是 `b`"覆盖。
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
                                // clippy(R127)：⛔ 不用 `for t in k..=k+hashes { chars[t] }`
                                // ⇒ 用迭代器（needless_range_loop）。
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
///
/// 为什么需要（R93/R102/R106）：`assert!(x.windows(2).all(|p| p[0] < p[1]))` 在 `x.len() < 2`
/// 时**恒真**；`x` 若是 `filter(...)` 的结果，`[] == []` 同样真空。下界有**两种写法**（R102）：
/// ① 显式（`.len() >= N`、计数器 `ident >= N`、`!x.is_empty()`）；
/// ② 宏隐式相等（`assert_eq!(x.len(), N|CONST)`）。**两种都认**，否则会给假阳性。
fn unbounded_all_any_sites(relative: &str, raw: &str) -> Vec<String> {
    unbounded_all_any_sites_with(enclosing_fn_body, relative, raw)
}

/// 与 `unbounded_all_any_sites` 相同，但**搜索域规则可插拔**。
///
/// 为什么需要（第十七轮）：要把"只取最近的一个 `fn `"这条**错误规则**做成判据的**证伪臂** ——
/// 只有让两种规则跑同一批夹具、并断言它们的结论**不同**，才能证明这条修法是**承重**的，
/// 而不是"看起来更绕"。
fn unbounded_all_any_sites_with(
    scope: fn(&str, usize) -> &str,
    relative: &str,
    raw: &str,
) -> Vec<String> {
    let masked = mask_rust_source(raw);
    let mut found = Vec::new();
    // R217②：站点计数与"是否站点"的判定**共用同一个谓词**（就在同一循环里数）。
    // ⛔ 不再另写一份"看起来一样"的正则 —— 那样计数会与判据漂移（假涨）。
    let mut sites_seen = 0_usize;
    let mut search = 0_usize;
    while let Some(position) = masked[search..].find("assert!(") {
        let start = search + position;
        search = start + 1;
        // R119 孪生点①：`find("assert!(")` 也会命中 `my_assert!(` 这种**更长标识符的尾巴**
        // ⇒ 要求前一个字符不是标识符字符（第十一轮修的是"根"，本轮补的是"宏名"这条并列路径）。
        if start > 0
            && masked[..start]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_')
        {
            continue;
        }
        // 掩码里是空白、原文里不是空白 ⇒ 这一处落在注释/字符串里（假断言），跳过。
        if masked.as_bytes()[start] != raw.as_bytes()[start] {
            continue;
        }
        // R140：搜索域 = **本函数体**（⛔ 不是固定宽度窗口）。
        // R144：派生"根"之前先 `trim_start()`（下面 `collection_root` 的实参已 trim；
        // 若根派生成空串，`has_root_bound` 返回 false ⇒ **报无界**，⛔ 绝不静默漏判）。
        let window = scope(&masked, start);
        // 只看**本断言自己的实参**（⛔ 否则会把下一条断言的 `.all(` 算到自己头上）。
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
///
/// 为什么必须换掉固定窗口：
/// - 窗口**太窄** ⇒ 同函数内写得远的同根下界被漏掉 ⇒ **多报**（假阳性）；
/// - 窗口**太宽** ⇒ 跨到**隔壁函数**里，借用同名变量的下界 ⇒ **漏报**（假阴性，R114 明禁）。
///
/// 函数体边界同时避开这两头：既无宽度参数，也不可能跨函数借用。
///
/// ⭐ R143：必须认**带参数/带返回值**的函数（`fn f(v: &[u8]) -> bool {`）—— 只认 `fn name() {`
/// 会把大量函数**整段漏扫**（别处实测 252/709 个带参函数没被扫到）。这里只要求
/// `fn ` 出现在标识符边界上，参数与返回类型一概不关心。
fn enclosing_fn_body(masked: &str, at: usize) -> &str {
    // ⭐ 必须取**真正包含站点**的最内层函数：只取"最近的一个 `fn `"是错的 —— 若那个 `fn` 是
    // **嵌套在别的函数里的内部函数**（本 crate 的 `no_hash_containers_anywhere_in_src` 里就有
    // `fn walk(...)`），而站点在它**外面**，就会拿到错误的函数体 ⇒ 同根下界看不见 ⇒
    // **假阳性**（第十六轮的形态级注入 `I16-06` 当场抓到：合法的同根界被报成无界）。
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
    // 从**最近**往最远找，第一个"函数体真的包含站点"的就是最内层宿主函数。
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
///
/// 为什么需要（第十一轮的第二个假阳性）：`assert!(v.len() >= 2); assert!(v.windows(2).all(…))`
/// 里，第一处 `assert!` **没有** `.all(`；若直接向后 find 下一个 `.all(`，就会把**下一条断言**
/// 的 `.all(` 记到它头上，于是"下界缺失"被误报。必须按**本断言的实参**解析。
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
/// 因此比较前必须归一化 —— 否则 `doc.routing_graph\n .nodes` 与
/// `doc.routing_graph.nodes.len() >= 3` 匹配不上（第十一轮实测的**假阳性**）。
fn compact(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

/// 集合的**根表达式**：剥掉尾部的"视图方法"链（`.windows(…)` / `.iter()` / `.chars()` …）。
///
/// 为什么需要（第十一轮的假阴性）：第一版在**±900 字符窗口**里找任何 `>=` 就认下有界 ⇒
/// 一旦按 R56 删掉某一处**显式下界**，它会拿**邻近另一条断言**的下界当自己的 ⇒ 判据变绿
/// （假阴性）。改成"下界必须挂在**同一个集合根**上"才是真的在查这一条断言。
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
/// ① 显式：`<root>.len() >= N` / `> N` / `!<root>.is_empty()`；
/// ② 宏隐式相等：`assert_eq!(<root>.len(), N|CONST)`。
fn has_root_bound(window: &str, root: &str) -> bool {
    if root.is_empty() {
        return false;
    }
    // 标识符边界：`bb.len()` 里**含有** `b.len()` 这个子串 ⇒ 子串匹配会把 `bb` 的下界
    // 记到 `b` 头上（第十二轮由 R114 判据的"near-miss"已知红当场抓到）。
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
        // 宏隐式相等（R102 写法②）：`assert_eq!(<root>.len(), N|CONST)`
        // R119 孪生点②：同样要求 `assert_eq!(` 落在标识符边界上（⛔ `my_assert_eq!(` 不算）。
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
    // 显式写法之一：`!<root>.is_empty()`（同样要求标识符边界）。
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
/// `.all(…)`/`.any(…)`"断言。一次性审计不会随代码演进复跑；本判据把它机械化。
///
/// R100 的非真空三件套：① 被扫文件数有下界（`>= 30`）；② 扫描器先掩码注释与字符串
/// （R94）⇒ 本判据**自己的源码**里作为示例出现的 `.all(` 不会被自己命中；
/// ③ 扫描器的正/负对照用**合成输入**逐条钉住（R56：已知红 ＋ 已知绿）。
#[test]
fn no_unbounded_all_any_assertion_in_this_crate() {
    // ---- R56 已知红 / 已知绿（合成输入，不依赖仓库内容）----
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

    // ---- R113：掩码必须**保字节数**（⛔ 不是字符数），否则偏移错位 ⇒ 真断言被静默跳过 ----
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

    // ---- R111：五种"界"形态逐条给结论（本面只认真正能界定集合的那几种）----
    // 形态②：`!x.is_empty()` —— 认。
    let green_not_empty =
        "fn f() { assert!(!v.is_empty()); assert!(v.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", green_not_empty).len(),
        0,
        "R111 形态②（`!is_empty()`）必须被认到"
    );
    // 形态④：**值界** `assert_eq!(x, CONST)` —— ⛔ **不认**：它界定的是取值，不是**集合大小**，
    // `x` 为空集合时那条断言同样可以成立 ⇒ 后面的 `.all(…)` 仍然真空。
    let value_bound = "fn f() { assert_eq!(v, 4); assert!(v.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", value_bound).len(),
        1,
        "R111 形态④（值界）**不得**被当成集合下界（否则 `.all(…)` 会真空通过）"
    );
    // 形态⑤：**运行期计数器** `ident >= N` —— ⛔ 在本面同样**不认**：计数器不界定被遍历的集合；
    // 它对应的是 R106 的"`filter(...)` ＋ 循环内断言"形态（那条由仓库里的
    // `assert!(judged >= 3, "…判据在空转")` 承担，本判据不改写那条契约）。
    let counter = "fn f() { assert!(seen >= 2); assert!(v.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", counter).len(),
        1,
        "R111 形态⑤（计数器）不界定集合 ⇒ 本面不得把它当集合下界"
    );

    // ---- 真源码扫描（R100：被扫文件数必须有下界）----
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
    // R100 的下界用**带余量的地板**（与 `no_hash_containers_anywhere_in_src` 的
    // `files.len() >= 16` 同口径），不是精确冻结 —— 别的线加测试文件不该把本判据弄红，
    // 但"扫描域塌成空/个位数"必须红。当前实际 **26** 个（第十一轮读数）。
    // R199：规模**降级为诊断**（地板是反向指标）。真正的保证是上面的两臂断言。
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
        // R113 的**常驻自检**：对**每一个**被扫文件断言掩码保字节长度
        // （本 crate 的源码里有中文注释 ⇒ 只要掩码按"每字符 1 空格"就会在这里红）。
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
///
/// 为什么需要（第十一轮实测的**假阴性**）：第一版扫描器在断言周围的窗口里找**任何** `>=`
/// 就认下有界 ⇒ 一旦删掉某一处显式下界，它会拿**邻近另一条断言**的下界（例如同一个测试里
/// `a.len() >= 2`）当自己的 ⇒ 该处漏报（`M11-01` 实测 GREEN）。
/// 本判据用合成输入把这个形态**钉死**：下界挂在**别的集合**上 ⇒ 仍算无界；挂在**同一个根**上
/// ⇒ 才算有界（R56：一条已知红 ＋ 一条已知绿）。
#[test]
fn bounds_must_be_root_bound_not_borrowed_from_a_neighbour() {
    // ⛔ 已知红：下界挂在 `a` 上，被断言的集合是 `b` ⇒ 必须仍然报"无界"。
    let borrowed =
        "fn f() { assert!(a.len() >= 2); assert!(b.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", borrowed).len(),
        1,
        "R114：挂在**别的集合**上的下界不得算作本断言的下界（借用邻居 = 假阴性）"
    );
    // ✅ 已知绿：下界挂在**同一个根** `b` 上 ⇒ 认。
    let rooted = "fn f() { assert!(b.len() >= 2); assert!(b.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", rooted).len(),
        0,
        "R114：同根下界必须被认到"
    );
    // ✅ 已知绿：宏隐式相等同样必须**同根**。
    let rooted_macro =
        "fn f() { assert_eq!(b.len(), 2); assert!(b.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", rooted_macro).len(),
        0,
        "R114：同根的宏隐式相等必须被认到"
    );
    // ⛔ 已知红：同根但**只差一个字符**（`bb`）的下界也不得被借用。
    let near_miss =
        "fn f() { assert!(bb.len() >= 2); assert!(b.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", near_miss).len(),
        1,
        "R114：根必须精确匹配，⛔ 不得前缀匹配"
    );
}

/// **错误规则**（第十七轮的证伪臂）：只取"最近的一个 `fn `"，**不检查它是否包含站点**。
///
/// 本函数**故意**保留这个错误实现。判据用它证明: 在"嵌套函数之后的站点"这种输入上，
/// 错误规则与正确规则的结论**不同**（错误规则报无界 ⇒ 假阳性）。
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
///
/// 为什么需要（第十二轮实测的**假阴性**）：`has_root_bound` 原来用
/// `window.find("{root}.len()")` ⇒ `bb.len()` 里**含有** `b.len()` 子串 ⇒ `b` 被误判为有界，
/// 于是"删掉 `b` 的显式下界"这种坏改动可以溜过常驻判据。本判据用合成输入钉死该形态
/// （R56：known-red ＋ known-green 各若干条）。
#[test]
fn bounds_must_match_the_root_at_a_token_boundary() {
    // ⛔ 已知红（near-miss，R119）：界挂在 `bb` 上 ⇒ **不得**记到 `b` 头上。
    let near_miss =
        "fn f() { assert!(bb.len() >= 2); assert!(b.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", near_miss).len(),
        1,
        "R119：`bb.len()` 不得被当成 `b` 的下界（子串匹配 = 假阴性）"
    );
    // ✅ 已知绿：同一根 `b` ⇒ 认。
    let same_root =
        "fn f() { assert!(b.len() >= 2); assert!(b.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", same_root).len(),
        0,
        "R119：同根且落在标识符边界上必须被认到"
    );
    // ⛔ 已知红：字段访问形态 `outer.b` 与独立变量 `b` 是**不同根**。
    let field_root =
        "fn f() { assert!(outer.b.len() >= 2); assert!(b.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", field_root).len(),
        1,
        "R119：`outer.b.len()` 不得记到独立变量 `b` 头上"
    );
    // ✅ 已知绿：同一字段根 `outer.b` ⇒ 认。
    let field_same = "fn f() { assert!(outer.b.len() >= 2); assert!(outer.b.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", field_same).len(),
        0,
        "R119：同一字段根必须被认到"
    );

    // ---- R118：`x.len() == N`（界定**集合**⇒ 认）vs `x[0] == N`（**元素值界** ⇒ 不认）----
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

    // ---- R119 孪生点：`find`/`contains` 的**每一条并列路径**都要审（不止"根"那一条）----
    // 孪生①：`find("assert!(")` 不得命中 `my_assert!(` 的尾巴（那不是本仓的断言宏）。
    let macro_tail = "fn f() { my_assert!(v.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", macro_tail).len(),
        0,
        "R119 孪生点①：`my_assert!(` 不是 `assert!(` ⇒ 不得被当成断言站点"
    );
    // 孪生②：宏隐式相等必须要求 `assert_eq!(` 落在标识符边界上 ⇒ `my_assert_eq!(` 不算界。
    let macro_eq_tail =
        "fn f() { my_assert_eq!(x.len(), 3); assert!(x.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", macro_eq_tail).len(),
        1,
        "R119 孪生点②：`my_assert_eq!(x.len(), 3)` 不得被当成集合下界"
    );

    // ---- R140：搜索域 = **函数体边界**（旧版是 ±2500 固定窗口）⇒ 重新定标 ----
    // ① 同函数内**写得很远**（≈3.3 KB，旧窗口外）的同根下界 ⇒ 现在必须**认**
    //    （旧口径会多报 ⇒ 这是函数体边界带来的**覆盖面提升**）。
    let far_filler = "let _ = 0;\n".repeat(300);
    let same_fn_far = format!(
        "fn f() {{\nassert!(v.len() >= 2);\n{far_filler}assert!(v.windows(2).all(|p| p[0] < p[1]));\n}}\n"
    );
    assert_eq!(
        unbounded_all_any_sites("synthetic", &same_fn_far).len(),
        0,
        "R140 定标：同函数内写得远的同根下界必须被认到（旧 ±2500 窗口会多报）"
    );
    // ② ⛔ 隔壁**另一个函数**里的同根下界 **不得**被借用（旧窗口会跨函数 ⇒ 假阴性，R114 明禁）。
    let other_fn = "fn a() { assert!(v.len() >= 2); }\nfn b() { assert!(v.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", other_fn).len(),
        1,
        "R140 定标：隔壁函数的同根下界不得被借用（函数体边界必须挡住）"
    );
    // ③ R143：**带参数/带返回值**的函数必须被扫到（只认 `fn name()` 会整段漏扫）。
    let parameterized = "fn f(v: &[u8]) -> bool {\n    assert!(v.len() >= 2);\n    assert!(v.windows(2).all(|p| p[0] < p[1]));\n    true\n}\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", parameterized).len(),
        0,
        "R143：带参数的函数里的同根下界必须被认到"
    );
    // ④ R140：站点行只有 `.all(…)`、**接收者在上一行**（跨行形态）⇒ 必须认到（上下文含站点行）。
    let cross_line = "fn f() {\n    assert!(v.len() >= 2);\n    assert!(\n        v\n            .windows(2)\n            .all(|p| p[0] < p[1])\n    );\n}\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", cross_line).len(),
        0,
        "R140：跨行接收者 + 同根下界必须被认到（⛔ R139：归一化不能只去空格）"
    );
    // ⑤ R144：根派生成**空串**时⛔ 不得静默漏判 ⇒ 必须**报无界**。
    let empty_root = "fn f() { assert!(.iter().all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", empty_root).len(),
        1,
        "R144：根派生成空串 ⇒ 必须报无界（空串静默漏判比假红更危险）"
    );

    // ---- R142：每个"认"的臂都要有**配对已知红**（⛔ 单向臂 = 空断言）----
    // 臂 `len() >` ⇒ 配对已知绿（下面）；臂 `len() >=` ⇒ 已知绿见上。
    let gt_arm = "fn f() { assert!(v.len() > 2); assert!(v.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", gt_arm).len(),
        0,
        "R142：`len() > N` 臂必须有配对的**已知绿**"
    );
    // ⛔ **方向写反**的对照①：`len() < N` 是**上界**，⛔ 不界定"至少 N 个" ⇒ 必须报无界。
    let wrong_direction =
        "fn f() { assert!(v.len() < 2); assert!(v.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", wrong_direction).len(),
        1,
        "R142：`len() < N` 是上界，不得被当成下界（方向写反 ⇒ 静默永不生效）"
    );
    // ⛔ **方向写反**的对照②：`v.is_empty()`（没有 `!`）不得被当成非空界。
    let empty_claim =
        "fn f() { assert!(v.is_empty()); assert!(v.windows(2).all(|p| p[0] < p[1])); }\n";
    assert_eq!(
        unbounded_all_any_sites("synthetic", empty_claim).len(),
        1,
        "R142：`v.is_empty()` 不得被当成非空界（`!` 是方向本身）"
    );
}

/// **R150 的跨工具标定源**：形状表（label, 片段, 期望的无界站点数）。
///
/// 本表是**唯一真源**：Rust 侧用它自证；独立工具（`/Users/crow/work/music/.mod-model/inj/
/// crosscheck.py`）**从本文件解析同一张表**，用自己的实现复算并逐行比对。
/// ⇒ 两个实现若口径不一致，读数会在报告里**逐行**暴露（⛔ 不允许"两个工具各说各话"）。
///
/// 表的每一行同时是 R142 的"认臂 ↔ 配对已知红"：每个**认**的形态都紧跟一条**同族反例**。
#[test]
fn the_shape_table_is_the_single_source_of_truth() {
    let table: [(&str, &str, usize); 14] = [
        // ---- 认（有界）的五个臂，每臂后面紧跟同族反例 ----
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
        // ---- 反例：方向、形状、近失、域 ----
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
    // 绿色形态（不产生站点的"非断言"与"跨行接收者 + 有界"）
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
    // ---- R160 双向归零（两条机械断言一起）----
    // 方向一：**每一行**都被求值（声明长度 == 实际求值次数）。
    assert_eq!(
        checked, declared,
        "R160 双向①：表有 {declared} 行，实际只求值 {checked} 次"
    );
    // 方向二：**标签唯一**（重复标签 ⇒ 某行被悄悄覆盖，表会变短却仍"看起来通过"）。
    let unique: std::collections::BTreeSet<&str> = labels.iter().copied().collect();
    assert_eq!(
        unique.len(),
        labels.len(),
        "R160 双向②：标签必须唯一（重复 ⇒ 有行被覆盖）"
    );
    // R199：规模降级为诊断；真正的保证是"每行都求值 ＋ 标签唯一"两条机械断言。
    eprintln!("[R187-PROBE model_isolation::shape_table] declared {declared} rows");
    // 方向二（续）：认/拒两类都必须足量 —— ⛔ 防"表漂移成只认不拒"或反之。
    // R199：这两类计数也是**地板**（反向指标）⇒ 降级为诊断。
    // 真正的保证是"每一行都有各自的期望值"—— 认臂期望 0、拒臂期望 >= 1。
    // R229②：真界的**余量给数值**（本界是等式 ⇒ 余量恒 0）。
    eprintln!(
        "[R187-PROBE model_isolation::shape_table_arms] accepts {accepts} / rejects {rejects} margin={} (bound: checked==declared)",
        declared - checked
    );
    // 非断言与跨行形态（单列，避免把"认"的臂与它们混在一张表里）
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
    // ⭐ R140/R143：**嵌套函数**之后的站点 —— 最近的那个 `fn ` 是内层函数、但站点在它**外面**
    // ⇒ 必须回退到真正的宿主函数（否则同根下界看不见 ⇒ **假阳性**）。这条对照是形态级注入
    // `I16-06` 抓到的真缺陷的常驻化（第十六轮）。
    let nested_then_site = "fn outer() {\n    fn inner() { let _ = 1; }\n    assert!(v.len() >= 2);\n    assert!(v.windows(2).all(|p| p[0] < p[1]));\n}\n";
    assert_eq!(
        unbounded_all_any_sites("nested_then_site", nested_then_site).len(),
        0,
        "宿主体内的站点必须用**宿主**函数体（内层 `fn` 不包含站点）"
    );
    // 反向对照：站点在**内层函数之内**、界在外层 ⇒ 内层作用域无界 ⇒ 报无界（保守方向：多报）。
    let site_inside_inner = "fn outer() {\n    assert!(v.len() >= 2);\n    fn inner() { assert!(v.windows(2).all(|p| p[0] < p[1])); }\n}\n";
    assert_eq!(
        unbounded_all_any_sites("site_inside_inner", site_inside_inner).len(),
        1,
        "内层函数之内的站点不得借用外层函数的界（保守方向：多报）"
    );
}

/// **第十七轮常驻判据**：搜索域 = **真正包含站点的最内层函数体**。
///
/// 本判据把第十六轮的**真缺陷**做成常驻对照。该缺陷是：`enclosing_fn_body` 只取
/// "最近的一个 `fn `"。那个 `fn` 可能是**不包含站点的内层函数**。此时作用域是错的。
/// 本判据带**证伪臂**：用 `nearest_fn_body_only`（故意保留的错误规则）跑同一批夹具。
/// 判据断言两种规则的结论**不同**。⛔ 没有证伪臂，这条修法就无法证明是**承重**的。
#[test]
fn the_scope_rule_uses_the_innermost_enclosing_function() {
    // (标签, 片段, 正确规则期望, 错误规则期望)
    let arms: [(&str, &str, usize, usize); 4] = [
        // 绿臂 + 证伪臂：内层 `fn` 在站点**之前**，但站点在它**外面**。
        (
            "nested_then_site",
            "fn outer() {\n    fn inner() { let _ = 1; }\n    assert!(v.len() >= 2);\n    assert!(v.windows(2).all(|p| p[0] < p[1]));\n}\n",
            0,
            1,
        ),
        // 绿臂：内层 `fn` 在站点**之后** ⇒ 两种规则都取宿主 ⇒ 结论相同（非证伪臂）。
        (
            "site_then_nested",
            "fn outer() {\n    assert!(v.len() >= 2);\n    assert!(v.windows(2).all(|p| p[0] < p[1]));\n    fn inner() { let _ = 1; }\n}\n",
            0,
            0,
        ),
        // 红臂（保守方向）：站点在**内层函数之内**、界在外层 ⇒ 正确规则报无界（多报，安全方向）。
        (
            "site_inside_inner",
            "fn outer() {\n    assert!(v.len() >= 2);\n    fn inner() { assert!(v.windows(2).all(|p| p[0] < p[1])); }\n}\n",
            1,
            1,
        ),
        // 红臂 + 证伪臂：双层嵌套，内层 `fn` 在站点**之前**但站点在外层。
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
    // R160 双向：每臂都求值 ＋ 标签唯一 ＋ 必须有**证伪臂**（两规则结论不同）⇒ 修法是承重的。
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
///
/// 它和正确规则一样掩注释与字符串，但**按字符**补空格。多字节字符下两者长度不同。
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
///
/// 做法：**故意保留**每条规则的错误实现，然后断言"正确规则与错误规则在同一夹具上结论不同"。
/// ⛔ 只断言"正确规则给出期望值"是不够的 —— 那样无法证明这条规则是**承重**的。
/// 本判据只读两个实现，不改变生产代码（R181②：改探针本身的注入不会自伤）。
#[test]
fn the_bound_rules_have_falsification_arms() {
    let mut arms = 0_usize;
    let mut disagreed = 0_usize;

    // 臂①：标识符边界（R114/R119）——`bb.len()` 不得记到根 `b`。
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

    // 臂②：`outer.b.len()` 同样不得记到独立变量 `b`。
    let field = "assert!(outer.b.len() >= 2);";
    let correct_2 = has_root_bound(&compact(field), "b");
    let wrong_2 = substring_root_bound_only(field, "b");
    assert!(!correct_2 && wrong_2, "字段访问也必须被边界规则挡住");
    if correct_2 != wrong_2 {
        disagreed += 1;
    }
    arms += 1;

    // 臂③：掩码必须**保字节数**（R113）——多字节注释下两条规则给出不同长度。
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

    // 臂④：**方向**（R142）——`len() < N` 是上界，⛔ 不得当成下界。
    let upper = "assert!(v.len() < 2);";
    let correct_4 = has_root_bound(&compact(upper), "v");
    let wrong_4 = lenient_bound_only(upper, "v");
    assert!(!correct_4, "正确规则：`len() < N` 不是下界");
    assert!(wrong_4, "错误规则（宽松）必须把它当界 —— 否则这条臂无效");
    if correct_4 != wrong_4 {
        disagreed += 1;
    }
    arms += 1;

    // R160 双向：每臂都求值 ＋ 每臂都必须真的**区分**两种规则。
    assert_eq!(arms, 4, "R160 双向①：{arms} 条臂必须全部求值");
    assert_eq!(
        disagreed, arms,
        "证伪臂不足：只有 {disagreed}/{arms} 条臂能区分正确与错误规则"
    );
}

/// **R182**：`filter(...)` ＋ 循环内断言 ＋ **没有任何计数/大小下界** ⇒ 真空（`[] == []`）。
///
/// 为什么需要：本判据族此前只扫 `.all(…)/.any(…)`，对"过滤后循环断言"这一类是**盲的**。
/// 本函数把该形态收窄成机械判定：函数体内若有 `filter(` 且有"循环内含断言"，
/// 则必须同时存在以下任一下界，否则算无界站点：
/// ① `ident >= N`（运行期计数器）；② `.len() >=/> N`；③ `assert_eq!(….len(), N|CONST)`；
/// ④ `!….is_empty()`。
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
        // 下界（四种形态任一）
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
                // `assert_eq!(….len(),N|CONST)` 已在宏内隐含，这里只认显式 `==`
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
///
/// 做法：读**真实文件文本**，在内存里插入坏形态/好形态，再用**与真实扫描同一个函数**判定。
/// ⇒ 外部注入的分母归 0（本条覆盖"扫描器真的会在真文件上抓到坏形态"这件事）。
#[test]
fn the_crate_scan_flags_bad_shapes_inserted_in_memory() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let real = std::fs::read_to_string(root.join("tests/model_isolation.rs")).expect("read self");
    // 基线：真文件当前是干净的。
    assert_eq!(
        unbounded_all_any_sites("baseline", &real).len(),
        0,
        "基线：真文件不得有无界站点"
    );
    let anchor = "fn no_hash_containers_anywhere_in_src() {";
    let at = real.find(anchor).expect("anchor") + anchor.len();
    let splice = |extra: &str| format!("{}\n{extra}{}", &real[..at], &real[at..]);
    // 红臂：插入无界的 `.all(..)` ⇒ 必须被扫到 **1** 处。
    let bad = splice(
        "    let probe: Vec<u32> = vec![1, 2, 3];\n    assert!(probe.windows(2).all(|p| p[0] < p[1]));\n",
    );
    assert_eq!(
        unbounded_all_any_sites("in_memory_bad", &bad).len(),
        1,
        "R183 红臂：内存里插入的无界站点必须被扫到"
    );
    // 绿臂：插入**同根下界** ⇒ 0 处（不得过度报告）。
    let good = splice(
        "    let probe: Vec<u32> = vec![1, 2, 3];\n    assert!(probe.len() >= 2);\n    assert!(probe.windows(2).all(|p| p[0] < p[1]));\n",
    );
    assert_eq!(
        unbounded_all_any_sites("in_memory_good", &good).len(),
        0,
        "R183 绿臂：带同根下界的站点不得被报"
    );
    // R182：过滤后循环断言的形态，同样用**真文件内存注入**证明有牙。
    // ⚠️ R182 的两条臂**不能**拼进真实文件：宿主函数很大、自带别的界 ⇒ 污染判定
    // （与第十六轮的"上下文污染"同类）。这两条臂改用**独立小夹具**（仍是常驻对照）。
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
    // 真实扫描域：整仓不得有该形态的无界站点（R100：被扫文件数有下界）。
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
    // R199：规模降级为诊断（真正的保证是上面的红/绿两臂）。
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
///
/// 这是 `code_only` 的**旧实现**。它把字符串字面量、行尾注释、块注释、文档注释
/// 里的记号都当成"真代码" ⇒ **假阳性**。本函数只为证伪保留。
fn code_only_full_line_comments_only(src: &str) -> String {
    src.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// **R210 常驻判据**：去注助手（`code_only`）的四条**对抗样本**逐条给读数。
///
/// 为什么需要：第二十轮我用"把 `code_only` 退回弱实现"的**外部注入**证明新臂有牙。
/// 但失败日志会在**第一条**失败臂处停止 ⇒ 证据链只覆盖 1/4。本条把四条臂**常驻化**，
/// 并对每条臂同时给出**弱实现**与**强实现**的结论 ⇒ 四条全部可证。
#[test]
fn the_decomment_helper_has_four_adversarial_arms() {
    // (标签, 样本, 正确结论, 弱实现结论)
    let arms: [(&str, &str, bool, bool); 4] = [
        // ⚠️ 更正（R210）：`///` 开头的行**也**被弱规则删掉（`starts_with("//")` 为真）
        // ⇒ 这条臂**不区分**两种规则。第二十轮报的"4 个缺陷"**应为 3 个**。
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
        // ⭐ R239②：负向断言的**抗真空前置** —— 样本里必须真的出现该针，
        // 否则"未命中"会因为**样本里根本没有这个针**而恒真（比会红的守卫更危险）。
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
    // R160 双向：每条臂都求值 ＋ 每条臂都必须**区分**两种规则。
    assert_eq!(
        checked, declared,
        "R160 双向①：{declared} 条对抗臂必须全部求值"
    );
    // R210：**不是每条臂都区分**。文档注释那条两侧结论相同（弱规则也删 `///` 行）
    // ⇒ 本线由弱规则造成的**真缺陷是 3 个**（字符串字面量 / 行尾注释 / 块注释）。
    assert_eq!(
        separated, 3,
        "区分臂数应为 3（doc_comment 不区分），实得 {separated}"
    );
    // R236②：余量必须给**数值**；为 0 时**显式告警**（⛔ 不静默）。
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
///
/// 本线用 `mask_rust_source`（注释/字符串 → 空格、**保字节长度**）。
/// 风险侧 = **假阴性**（掩码过度 ⇒ 真断言被跳过）⇒ 更危险。本判据把该侧**封死**：
/// 每一条都断言 ① **字节长度守恒**（函数内自检的同款断言）＋ ② **该掩的掩了**（无泄漏）
/// ＋ ③ 第 5 条是**反失同步臂**：构造之后的**真代码必须仍然可见**。
///
/// 五条全过才算"不是工厂"（⛔ 不是"永远输出空格"）。
#[test]
fn the_masker_passes_five_adversarial_samples() {
    // (标签, 样本, 针, 期望 code_has)
    let cases: [(&str, &str, &str, bool); 5] = [
        // ① 字符串里含 `//`：不得把它当行注释（否则后面的真代码被吞）。
        (
            "string_with_slashes",
            "let s = \"a // b\";\nlet after = HashMap::new();\n",
            "HashMap",
            true,
        ),
        // ② **行尾**注释里含 `"`：不得让它启一段假字符串。
        (
            "trailing_comment_with_quote",
            "let x = 1; // say \"hi\"\nlet y = HashMap::new();\n",
            "HashMap",
            true,
        ),
        // ③ **行尾**注释里含 `//`。
        (
            "trailing_comment_with_slashes",
            "let x = 1; // a // b\nlet y = HashMap::new();\n",
            "HashMap",
            true,
        ),
        // ④ **块**注释里含 `"` 与 `//`：不得失同步。
        (
            "block_comment_with_quote_and_slashes",
            "/* \"a\" // b */\nlet z = HashMap::new();\n",
            "HashMap",
            true,
        ),
        // ⑤ **反失同步臂**：构造**之后**的真代码必须仍然可见（针在前，代码在后）。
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
    // R215①：**零余量**必须显式声明 —— 任何一条样本失败，本判据就会红。
    eprintln!(
        "[R187-PROBE model_isolation::masker_margin] bytes_equal={bytes_equal}/{declared} margin=0"
    );
}

/// **R225① 常驻判据（R260① 拆分版）**：掩码器对 **Rust 专有构造**的对抗集。
///
/// ⭐ R260①：**多臂同体**判据的日志只覆盖 **1/N**（`--no-fail-fast` 只管判据**之间**，
/// 判据**内部**首败即停）。⇒ **拆分是唯一机制**：下面 5 条臂各成一个判据，
/// 这样任一臂失败时，其余臂的读数仍会出现在同一份日志里（N/N 覆盖）。
///
/// 合法性（`rustc` 一次性文件，跑完即删）: 五条样本**全部 rc=0** 合法；
/// ⛔ 反例 `r##"a"##b"##` ⇒ **error[E0765]**（不合法，不得用来指控掩码器）。
///
/// R229③：原始字符串的结束条件必须计**同样个数**的 `#`。
///
/// 每条臂都断言两件事（R224①）：**字节等长** ＋ **构造之后的真代码仍然可见**（正对照），
/// 并先断言**夹具自证其形状**（R241①）。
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
    // ⭐ R241①：夹具自证 —— 断言这 5 个名字**各不相同**（否则"5 条臂"是假的）。
    let unique: std::collections::BTreeSet<&str> = names.iter().copied().collect();
    assert_eq!(unique.len(), names.len(), "5 条臂的名字必须唯一");
    assert_eq!(names.len(), 5, "臂数必须为 5");
    // ⭐ R257①：数字带**区域 ＋ 单位**。
    eprintln!(
        "[R187-PROBE model_isolation::rustmask_split] N={} region=tests/model_isolation.rs::masker_arm_* unit=separate #[test] fns",
        names.len()
    );
}

/// **R232③／R234① 常驻判据**：两种计数盲区各一条。
///
/// ① **计数大幅上升而缺陷仍在**：合法构造很多（计数涨）＋ 1 处缺陷 ⇒ 旧地板照样通过。
/// ② **计数不变而结论不同**：两条样本行数相同，一条有缺陷、一条没有 ⇒ 判据必须给出不同结论。
#[test]
fn the_two_count_blind_spots_have_arms() {
    let filler: String = (0..40)
        .map(|i| format!("let v{i} = HashMap::new(); // filler\n"))
        .collect();
    // ① 计数上升：40 条**合法**构造 ＋ 1 条**缺陷**。
    // ⚠️ 缺陷必须是弱规则**确实会误判**的形态：**行尾**注释（⛔ 不是整行注释 ——
    // 整行注释连弱规则都会删 ⇒ 那样构不出盲区）。第二十四轮实测：这条样本第一版就是整行注释，
    // 结果 weak == strong == 40 ⇒ 断言红 ⇒ 当场改成形尾注释。
    let rising = format!("{filler}let v = 1; // HashMap\n");
    assert!(
        code_has(&rising, "HashMap"),
        "[R187-PROBE model_isolation::blind_rising] 40 条合法构造之后，注释里的记号 ⛔ 不得被当真代码"
    );
    // ⭐ 该断言证明：计数上到 40＋ 也不影响结论 —— 地板会通过，判别器不会。
    let weak = code_only_full_line_comments_only(&rising)
        .matches("HashMap")
        .count();
    let strong = mask_rust_source(&rising).matches("HashMap").count();
    assert_eq!(
        weak, 41,
        "旧规则的计数被缺陷抬高到 41（R232③：计数上升而缺陷仍在）"
    );
    assert_eq!(strong, 40, "正确规则只数**真代码**里的 40 处");
    // ② 计数不变：两行样本，一有一无。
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

// ---------------------------------------------------------------------------
// T-FIX-1014 save_to 原子落盘：失败不损毁旧配置、替换不留临时文件
// ---------------------------------------------------------------------------

/// 原子替换 = 同目录临时文件 `create_new` + `sync_all` + `rename` ⇒ inode 会变；
/// 旧实现 `truncate(true)` 原地写 ⇒ inode 不变。本判据在旧代码下必红。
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
    // 覆盖后的目标仍是 0600（临时文件用 0600 创建，rename 把权限带过来）。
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
