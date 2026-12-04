//! `LocalMachineConfig` —— **本机配置层**（`MODEL-ISO-001` 第 3 层）。
//!
//! 规范来源：`docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` §2 `[MODEL-ISO-001]`：
//!
//! > **`LocalMachineConfig`（本机配置层）**：本机声卡物理端口绑定、外部编辑器绝对路径、
//! > 云端 API Token。敏感凭据存入系统安全密钥链（OS Keychain），工程内仅存引用指针。
//!
//! ## 三层里最敏感的一层，落盘**必须在工程之外**
//!
//! 本层与 [`crate::project::YebanProjectV1`] 的区别不是"存哪儿方便"，而是**谁能看到它**：
//!
//! | 事实 | 本机配置 | 工程文档 |
//! | :--- | :--- | :--- |
//! | 落盘位置 | `~/.yeban/config.json`（[`LocalMachineConfig::default_path`]） | `.yeban` 容器 |
//! | 是否随工程分发 | **否**（绝不进 Commit、绝不进容器） | 是（这是作品本体） |
//! | 文件权限 | **Unix 权限位 `0600`**（[`LOCAL_CONFIG_FILE_MODE`]）；⚠ **非 Unix 上本模块不提供等价的收紧**，由 [`file_permission_tightening_is_supported`] **如实上报** | 由容器/仓库策略决定 |
//! | 是否含凭据 | 只含**引用指针** [`SecretRef`] | 一格都不许有 |
//!
//! ⭐ **落盘序列（两平台一致）**：`save_to` 在 **Unix 与非 Unix 上走同一条序列** ——
//! `write_all` ⇒ **`sync_all`** ⇒ `drop`（"落盘前 fsync"，与 `[ARCH-SEC-004]` 的
//! `store.rs` 原子写同惯例；⭐ `sync_all` 是跨平台 std API）。
//! ⚠ 两平台的**唯一**差异是**权限收紧**：Unix 额外置 `0600`（并在已存在时显式
//! `set_permissions`），非 Unix **不提供等价收紧**、由
//! [`file_permission_tightening_is_supported`] **如实上报**。
//!
//! 判据 `crates/yeban-model/tests/model_isolation.rs` 逐个断言：
//! 容器 `project.json` 的递归键集合里**没有**本模块的任何字段名、
//! 容器字节里**没有**配置里的引用名、容器往返之后配置仍在 `~/.yeban/…` 那一侧。
//!
//! ## 凭据边界：**类型上拿不到密钥 material**
//!
//! [`SecretRef`] 是一个**只装条目名**的字符串（`newtype`，字段私有，反序列化时校验）。
//! 它**没有**任何字段能承载密钥本体；密钥本体只存在于 [`SecretMaterial`] 里，而
//! `SecretMaterial`：
//!
//! - **没有** `Serialize` / `Deserialize`（`compile_fail` doc-test 常驻，见该类型文档）；
//! - `Debug` 输出被打码（[`SecretMaterial`] 的 `Debug` 实现只打印长度）；
//! - `Drop` 时对缓冲区做**best-effort 清零**（安全代码，无 `unsafe`）。
//!
//! 真实 OS Keychain 后端已由 T-FIX-2005300 接入（关闭 notes N1）：
//! `keyring-core` + 各平台原生 store（macOS Keychain / Windows Credential Manager /
//! Secret Service），见 [`KeyringSecretStore`]。[`SecretStore`] trait 仍是抽象边界，
//! [`UnavailableSecretStore`] 仍是**默认的"不可用"实现**：它**永远返回明确错误**，
//! 绝不静默成功、绝不 panic。`secret_store_for` 对**未知**后端名返回
//! [`SecretStoreError::UnknownBackend`]。
//!
//! ## 确定性
//!
//! 三个集合全部 `BTreeMap`（红线 4 / `MODEL-AST-003`）⇒ 同一配置两次序列化逐字节相同
//! （判据 ⑥）。`Vec` 只用在 [`ExternalEditor::arguments`]：参数**顺序本身是语义**，
//! 用集合表达反而是错的。
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use keyring_core::{Entry as KeyringEntry, Error as KeyringError};

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;

/// 本机配置目录名（相对用户主目录）。
pub const LOCAL_CONFIG_DIR_NAME: &str = ".yeban";

/// 本机配置文件名。
pub const LOCAL_CONFIG_FILE_NAME: &str = "config.json";

/// 本机配置的 schema 版本（独立于工程的 `SCHEMA_VERSION`）。
pub const LOCAL_CONFIG_VERSION: u32 = 1;

/// 本机配置文件权限（`0600`：仅属主可读写）—— **Unix 语义**。
#[cfg(unix)]
pub const LOCAL_CONFIG_FILE_MODE: u32 = 0o600;

/// 本机配置目录权限（`0700`：仅属主可进入）—— **Unix 语义**。
#[cfg(unix)]
pub const LOCAL_CONFIG_DIR_MODE: u32 = 0o700;

/// ⭐ 本编译目标上，**文件/目录权限收紧是否真的被应用**。
///
/// ⭐ **形状照 [`crate::local_config`] 的同族先例** —— `yeban-engine` 的
/// `supports_ftz_daz()`：平台做不到的能力**必须能被消费方查到**，⛔ 不许静默。
///
/// ⚠ **口径（⛔ 不含糊）**：`0600`／`0700` 是 **Unix 权限位**语义。Windows 用的是 ACL，
/// **与 0600 不等价**，且本模块**不提供**等价收紧（本仓口径：零新增依赖）⇒
/// 非 Unix 上 [`LocalMachineConfig::save_to`] 会**照常写成功**，但**权限未被收紧**。
/// 调用方若需要"仅属主可读"，**必须**先查本函数、⛔ 不许假定它成立。
#[must_use]
pub const fn file_permission_tightening_is_supported() -> bool {
    cfg!(unix)
}

/// 密钥引用名长度上限（字节）。
pub const MAX_SECRET_REF_LEN: usize = 128;

/// 默认密钥后端名（= **不可用**）。
///
/// T-FIX-2005300 的裁决：默认**保持**不可用——调用方必须显式点名 `os-keychain`
/// 等后端才碰 OS 密钥链；改默认是另一条语义变更，不在本单范围内。
pub const DEFAULT_SECRET_BACKEND: &str = "unavailable";

/// 已登记（"名字认识"）的密钥后端。
///
/// 认名字不等于**本平台可用**：`os-keychain` 在 macOS / Windows / Linux 上接原生
/// store；`macos-keychain` 只在 macOS 上、`windows-credential-manager` 只在 Windows 上、
/// `secret-service` 只在 Linux/Unix 上接原生 store；平台不匹配时返回占位实现，其方法
/// 返回 [`SecretStoreError::BackendUnavailable`]（明确错误）。平台匹配但 store 初始化
/// 失败时（如 Linux 上无 D-Bus 会话总线）同样退回占位实现——失败仍是响亮错误。
pub const KNOWN_SECRET_BACKENDS: [&str; 5] = [
    "unavailable",
    "os-keychain",
    "macos-keychain",
    "windows-credential-manager",
    "secret-service",
];

/// 本机配置层的错误类型。
///
/// 全部变体都**只**描述"为什么拒绝"，不带平台相关的模糊措辞：同一条坏配置在三个平台上
/// 必须得到同一个错误（判据能跨机复现的前提，同 `ContainerError` 的理由）。
#[derive(Debug, Error)]
pub enum LocalConfigError {
    // ------------------------------------------------------------------
    // 密钥引用名
    // ------------------------------------------------------------------
    /// 密钥引用名为空。
    #[error("secret reference name is empty")]
    EmptySecretRef,
    /// 密钥引用名超长。
    #[error("secret reference name is {len} bytes, over the {max}-byte limit")]
    SecretRefTooLong {
        /// 实际长度（字节）。
        len: usize,
        /// 上限（字节）。
        max: usize,
    },
    /// 密钥引用名含禁止字符（控制字符 / 空白）。
    ///
    /// 关键是**拒绝空白与控制字符**：它们让"条目名"变成可以夹带任意文本的通道
    /// （`MODEL-ISO-001` 要求这里只放**指针**，不是自由文本）。
    #[error("secret reference name contains a forbidden character {ch:?}")]
    SecretRefForbiddenChar {
        /// 被拒绝的字符。
        ch: char,
    },
    /// 标识符（设备名 / 端口名 / 服务商名）为空。
    #[error("{field} identifier is empty")]
    EmptyIdentifier {
        /// 字段名（`input_device` / `output_device` / `provider` …）。
        field: &'static str,
    },
    /// 标识符含控制字符（会把"标识"变成可以夹带任意文本的通道）。
    #[error("{field} identifier contains a forbidden control character {ch:?}")]
    IdentifierForbiddenChar {
        /// 字段名。
        field: &'static str,
        /// 被拒绝的字符。
        ch: char,
    },
    // ------------------------------------------------------------------
    // 外部编辑器
    // ------------------------------------------------------------------
    /// 外部编辑器路径不是绝对路径。
    #[error("external editor path `{path}` is not absolute")]
    EditorPathNotAbsolute {
        /// 被拒绝的路径。
        path: PathBuf,
    },
    // ------------------------------------------------------------------
    // 版本 / IO / JSON
    // ------------------------------------------------------------------
    /// 配置文件版本超出本读取器支持范围。
    #[error("local config version {found} is newer than the supported {supported}")]
    UnsupportedConfigVersion {
        /// 文件里的版本。
        found: u32,
        /// 本读取器支持的版本。
        supported: u32,
    },
    /// 主目录未知（`HOME` / `USERPROFILE` 都未设置）。
    #[error("cannot locate the home directory: neither HOME nor USERPROFILE is set")]
    HomeUnknown,
    /// 路径没有父目录（无法建目录 / 无法判断权限）。
    #[error("path `{path}` has no parent directory")]
    NoParentDirectory {
        /// 被拒绝的路径。
        path: PathBuf,
    },
    /// 文件系统错误。
    #[error("io error at `{path}`: {source}")]
    Io {
        /// 出错路径。
        path: PathBuf,
        /// 底层错误。
        #[source]
        source: std::io::Error,
    },
    /// JSON 序列化 / 反序列化错误。
    #[error("local config json error: {detail}")]
    Json {
        /// serde 的错误文本。
        detail: String,
    },
}

/// **云端 Token 的引用指针**（`MODEL-ISO-001` 第 3 层）。
///
/// 本类型只装**密钥链条目名**，例如 `yeban/cloud/anthropic`。它**不是**密钥本体，
/// 也没有任何字段能承载密钥本体 —— 这是类型层面的保证，不是约定。
///
/// 序列化形式是**一个 JSON 字符串**（不是对象）：即使日后有人想加字段，也得先改
/// `Serialize` 实现并让键集合判据变红。
///
/// ```
/// use yeban_model::local_config::SecretRef;
/// let r = SecretRef::new("yeban/cloud/anthropic").expect("合法条目名");
/// assert_eq!(serde_json::to_string(&r).unwrap(), "\"yeban/cloud/anthropic\"");
/// ```
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SecretRef(String);

impl SecretRef {
    /// 校验并构造一个引用指针。
    ///
    /// # Errors
    ///
    /// - 空串 ⇒ [`LocalConfigError::EmptySecretRef`]；
    /// - 超过 [`MAX_SECRET_REF_LEN`] 字节 ⇒ [`LocalConfigError::SecretRefTooLong`]；
    /// - 含控制字符或空白 ⇒ [`LocalConfigError::SecretRefForbiddenChar`]。
    pub fn new(entry: impl Into<String>) -> Result<Self, LocalConfigError> {
        let entry = entry.into();
        if entry.is_empty() {
            return Err(LocalConfigError::EmptySecretRef);
        }
        if entry.len() > MAX_SECRET_REF_LEN {
            return Err(LocalConfigError::SecretRefTooLong {
                len: entry.len(),
                max: MAX_SECRET_REF_LEN,
            });
        }
        if let Some(ch) = entry.chars().find(|c| c.is_control() || c.is_whitespace()) {
            return Err(LocalConfigError::SecretRefForbiddenChar { ch });
        }
        Ok(Self(entry))
    }

    /// 条目名（**可以**安全地写进本机配置文件；它只是指针）。
    #[must_use]
    pub fn entry(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SecretRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for SecretRef {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for SecretRef {
    /// 反序列化**也**走 [`SecretRef::new`] 的校验：坏条目名在读取时就被拒绝，
    /// 而不是等到使用时才炸。
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::new(raw).map_err(serde::de::Error::custom)
    }
}

/// **密钥 material**：只存在于内存，**永不**落盘（`MODEL-ISO-001` 第 3 层）。
///
/// 类型层面禁止持久化 —— 没有 `Serialize` / `Deserialize`：
///
/// ```compile_fail
/// // [MODEL-ISO-001 第 3 层]：密钥本体没有 Serialize ⇒ 这一行必须编译失败。
/// fn assert_serializable<T: serde::Serialize>() {}
/// assert_serializable::<yeban_model::local_config::SecretMaterial>();
/// ```
///
/// 对照（**必须编译成功**）证明上面那条不是探针写错了：
///
/// ```
/// fn assert_serializable<T: serde::Serialize>() {}
/// assert_serializable::<yeban_model::local_config::SecretRef>();
/// ```
pub struct SecretMaterial {
    /// 密钥字节。除 [`SecretMaterial::expose`] 外没有任何出口。
    bytes: Vec<u8>,
}

impl SecretMaterial {
    /// 从原始字节构造。
    #[must_use]
    pub fn from_bytes(bytes: impl Into<Vec<u8>>) -> Self {
        Self {
            bytes: bytes.into(),
        }
    }

    /// 从 UTF-8 文本构造（例如 `Bearer` token）。
    #[must_use]
    pub fn from_text(text: &str) -> Self {
        Self::from_bytes(text.as_bytes().to_vec())
    }

    /// 借出密钥字节 —— 名字刻意叫 `expose`：每次调用都应该是一次**审计点**。
    #[must_use]
    pub fn expose(&self) -> &[u8] {
        &self.bytes
    }

    /// 密钥长度（字节）。
    #[must_use]
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// 是否为空密钥。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
}

impl fmt::Debug for SecretMaterial {
    /// **打码**：`Debug` 是最容易被顺手打进日志 / 断言消息的通道，所以它不能泄密。
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SecretMaterial(<redacted {} bytes>)", self.bytes.len())
    }
}

impl Drop for SecretMaterial {
    /// best-effort 清零（安全代码，无 `unsafe`）：降低密钥在释放后仍留在堆页里的窗口。
    ///
    /// 诚实边界：这**不是**密码学意义上的擦除保证（编译器优化、swap、换页都可能留下副本）。
    /// 真正的保证需要 `zeroize` 之类依赖 —— 那要人类裁决，本线不引入。
    fn drop(&mut self) {
        // `slice::fill` 是安全代码里最直接的整段覆写；诚实边界见方法文档。
        self.bytes.fill(0);
    }
}

/// 密钥链后端错误。
#[derive(Debug, Error, PartialEq, Eq)]
pub enum SecretStoreError {
    /// 后端名**不认识**。
    #[error("unknown secret backend `{requested}` (known backends: {known})")]
    UnknownBackend {
        /// 调用方请求的后端名。
        requested: String,
        /// 已登记的后端名（逗号分隔）。
        known: String,
    },
    /// 后端**认识但当前不可用**（未接进来、平台不匹配，或平台服务不可达；
    /// 含默认的 `unavailable`）。
    #[error("secret backend `{backend}` is unavailable: {detail}")]
    BackendUnavailable {
        /// 后端名。
        backend: &'static str,
        /// 人话原因。
        detail: &'static str,
    },
    /// 条目不存在。
    #[error("secret entry `{entry}` not found in backend `{backend}`")]
    NotFound {
        /// 后端名。
        backend: &'static str,
        /// 条目名。
        entry: String,
    },
    /// 后端已接通，但本次调用失败（带平台返回的真实原因）。
    ///
    /// 与 [`SecretStoreError::BackendUnavailable`] 的分工：不可达 / 拒绝访问是
    /// "后端不可用"；其余调用失败（参数非法、超长、歧义、store 格式问题……）是
    /// "后端报错"，必须把平台消息原样带给调用方才算响亮。
    #[error("secret backend `{backend}` call failed: {detail}")]
    BackendError {
        /// 后端名。
        backend: &'static str,
        /// 平台返回的真实原因。
        detail: String,
    },
}

/// OS 安全密钥链的**抽象边界**（`MODEL-ISO-001` 第 3 层）。
///
/// 真实实现是 [`KeyringSecretStore`]（T-FIX-2005300 接入：macOS Keychain /
/// Windows Credential Manager / Secret Service）。
///
/// 刻意不加 `Send + Sync` 约束：那会替调用方做一个它可能不想要的裁决
/// （例如后端句柄是否需要跨线程）。实现体本身是 `Send + Sync` 的，但 trait
/// 不替调用方做这个承诺（原 needs N1 的悬置项，本单定案：约束仍不加）。
pub trait SecretStore {
    /// 后端名（用于错误信息与审计）。
    fn backend_name(&self) -> &'static str;

    /// 写入 / 覆盖一个条目。
    ///
    /// # Errors
    ///
    /// 后端不可用或写入失败时返回 [`SecretStoreError`]。
    fn put(&self, reference: &SecretRef, material: &SecretMaterial)
    -> Result<(), SecretStoreError>;

    /// 读取一个条目。
    ///
    /// # Errors
    ///
    /// 后端不可用或条目不存在时返回 [`SecretStoreError`]。
    fn get(&self, reference: &SecretRef) -> Result<SecretMaterial, SecretStoreError>;

    /// 删除一个条目。
    ///
    /// # Errors
    ///
    /// 后端不可用或条目不存在时返回 [`SecretStoreError`]。
    fn delete(&self, reference: &SecretRef) -> Result<(), SecretStoreError>;
}

/// **默认的"不可用"后端**：每个方法都返回明确错误。
///
/// 它的存在本身就是一条防线：在没有真实后端时，"写入密钥"**不可能**静默成功，
/// 于是也**不可能**有人误以为密钥已经被安全保存了。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnavailableSecretStore {
    /// 它替哪个后端名"占位"（`unavailable` / `os-keychain` …）。
    backend: &'static str,
    /// 不可用的原因（人话）。
    detail: &'static str,
}

impl Default for UnavailableSecretStore {
    fn default() -> Self {
        Self {
            backend: DEFAULT_SECRET_BACKEND,
            detail: "explicitly requested `unavailable` backend: no OS keychain is wired for it \
                     by design (T-FIX-2005300 keeps the default unavailable; name `os-keychain` \
                     to use the real backend)",
        }
    }
}

impl UnavailableSecretStore {
    /// 某个**已登记但本平台未接入**的后端占位实现（例如 Linux 上的 `macos-keychain`）。
    #[must_use]
    pub fn for_known_backend(backend: &'static str) -> Self {
        Self {
            backend,
            detail: "backend name is registered but has no native implementation on this platform",
        }
    }

    /// 某个**已登记且本平台有原生实现、但初始化失败**的后端占位实现
    /// （例如 Linux 上无 D-Bus 会话总线，Secret Service store 建不出来）。
    #[must_use]
    pub fn for_init_failure(backend: &'static str) -> Self {
        Self {
            backend,
            detail: "the native OS keychain store could not be initialized on this machine",
        }
    }

    /// 它占位的后端名。
    #[must_use]
    pub fn backend(&self) -> &'static str {
        self.backend
    }

    /// 不可用的原因。
    #[must_use]
    pub fn detail(&self) -> &'static str {
        self.detail
    }

    /// 统一的"不可用"错误。
    fn unavailable(&self) -> SecretStoreError {
        SecretStoreError::BackendUnavailable {
            backend: self.backend,
            detail: self.detail,
        }
    }
}

impl SecretStore for UnavailableSecretStore {
    fn backend_name(&self) -> &'static str {
        self.backend
    }

    fn put(
        &self,
        _reference: &SecretRef,
        _material: &SecretMaterial,
    ) -> Result<(), SecretStoreError> {
        Err(self.unavailable())
    }

    fn get(&self, _reference: &SecretRef) -> Result<SecretMaterial, SecretStoreError> {
        Err(self.unavailable())
    }

    fn delete(&self, _reference: &SecretRef) -> Result<(), SecretStoreError> {
        Err(self.unavailable())
    }
}

/// keyring 条目的服务名（固定）：macOS Keychain 的 service、Secret Service 的
/// `service` 属性、Windows Credential Manager 的目标名前缀都用它；条目名
/// （`SecretRef::entry()`）作 keyring 的 user / account。
pub const KEYRING_SERVICE: &str = "yeban";

/// **OS 原生密钥链的真实后端**（T-FIX-2005300，关闭 notes N1）。
///
/// - macOS → Keychain（`apple-native-keyring-store`）；
/// - Windows → Credential Manager（`windows-native-keyring-store`）；
/// - Linux/Unix → Secret Service（`zbus-secret-service-keyring-store`）。
///
/// 依赖选择见根 `Cargo.toml`：不用 `keyring` 门面 crate（它用进程全局默认 store，
/// 测试无法注入 mock），而是直接链接 `keyring-core` + 各平台 store，显式选 store。
/// 密钥走 `set_secret / get_secret`（字节级），不用 `set_password`（UTF-8 限定）。
/// 本实现**不**做任何降级：平台服务不可达时返回明确错误，绝不把密钥写进明文文件。
#[derive(Debug)]
pub struct KeyringSecretStore {
    /// 它实现的后端名（`os-keychain` / `macos-keychain` / …），用于错误信息与审计。
    backend: &'static str,
    /// 已打开的原生 store（构造时按平台选定；条目按调用逐个 `build`）。
    store: Arc<keyring_core::CredentialStore>,
}

impl KeyringSecretStore {
    /// 用调用方提供的 credential store 构造。
    ///
    /// 测试缝：可传入 `keyring_core::mock::Store` 做确定性往返判据（CI 上没有真
    /// keychain）；生产路径请用 [`secret_store_for`]，它按平台选原生 store。
    #[must_use]
    pub fn with_store(backend: &'static str, store: Arc<keyring_core::CredentialStore>) -> Self {
        Self { backend, store }
    }

    /// 按当前平台打开原生 store；打不开时返回 `None`
    /// （例如 Linux 上无 D-Bus 会话总线：`Service::new()` 连不上总线）。
    /// 调用方此时退回占位实现——方法返回 `BackendUnavailable`，仍是响亮错误。
    fn platform_store() -> Option<Arc<keyring_core::CredentialStore>> {
        // 每平台恰好一条 `let store` 生效（其余被 cfg 剪掉）；最后统一 map 成
        // trait 对象——不用 `return`，免得 clippy::needless_return 在尾分支上红。
        #[cfg(target_os = "macos")]
        let store = apple_native_keyring_store::keychain::Store::new().ok();
        #[cfg(target_os = "windows")]
        let store = windows_native_keyring_store::Store::new().ok();
        #[cfg(all(unix, not(target_os = "macos")))]
        let store = zbus_secret_service_keyring_store::Store::new().ok();
        #[cfg(not(any(target_os = "macos", target_os = "windows", unix)))]
        let store: Option<Arc<keyring_core::CredentialStore>> = None;
        store.map(|store| -> Arc<keyring_core::CredentialStore> { store })
    }

    /// 为一次调用建 keyring 条目（`build` 本身不做 I/O；失败只发生在参数非法时）。
    fn entry(&self, reference: &SecretRef) -> Result<KeyringEntry, SecretStoreError> {
        self.store
            .build(KEYRING_SERVICE, reference.entry(), None)
            .map_err(|error| map_keyring_error(self.backend, reference, error))
    }
}

impl SecretStore for KeyringSecretStore {
    fn backend_name(&self) -> &'static str {
        self.backend
    }

    fn put(
        &self,
        reference: &SecretRef,
        material: &SecretMaterial,
    ) -> Result<(), SecretStoreError> {
        let entry = self.entry(reference)?;
        entry
            .set_secret(material.expose())
            .map_err(|error| map_keyring_error(self.backend, reference, error))
    }

    fn get(&self, reference: &SecretRef) -> Result<SecretMaterial, SecretStoreError> {
        let entry = self.entry(reference)?;
        let bytes = entry
            .get_secret()
            .map_err(|error| map_keyring_error(self.backend, reference, error))?;
        Ok(SecretMaterial::from_bytes(bytes))
    }

    fn delete(&self, reference: &SecretRef) -> Result<(), SecretStoreError> {
        let entry = self.entry(reference)?;
        entry
            .delete_credential()
            .map_err(|error| map_keyring_error(self.backend, reference, error))
    }
}

/// 把 keyring 的错误映到本模块的错误分类。
///
/// - `NoEntry` ⇒ [`SecretStoreError::NotFound`]（条目确实不存在，不是"后端坏了"）；
/// - 平台不可达 / 拒绝访问 ⇒ [`SecretStoreError::BackendUnavailable`]（静态原因，
///   跨平台确定）；
/// - 其余调用失败 ⇒ [`SecretStoreError::BackendError`]（带平台返回的真实消息）。
fn map_keyring_error(
    backend: &'static str,
    reference: &SecretRef,
    error: KeyringError,
) -> SecretStoreError {
    match error {
        KeyringError::NoEntry => SecretStoreError::NotFound {
            backend,
            entry: reference.entry().to_owned(),
        },
        KeyringError::PlatformFailure(_) => SecretStoreError::BackendUnavailable {
            backend,
            detail: "the OS keychain call failed (platform service not reachable)",
        },
        KeyringError::NoStorageAccess(_) => SecretStoreError::BackendUnavailable {
            backend,
            detail: "the OS keychain denied access (locked or permission denied)",
        },
        other => SecretStoreError::BackendError {
            backend,
            detail: other.to_string(),
        },
    }
}

/// 按名字取一个密钥链后端。
///
/// # Errors
///
/// 后端名不在 [`KNOWN_SECRET_BACKENDS`] 里 ⇒ [`SecretStoreError::UnknownBackend`]。
/// **未知后端绝不静默降级**成默认后端：那会让"配置写错了"看起来像"密钥存好了"。
/// 平台匹配但原生 store 初始化失败时，返回占位实现（方法返回
/// [`SecretStoreError::BackendUnavailable`]），而不是在这里 `Err`——"名字认识"
/// 的约定不变，失败仍是响亮错误。
pub fn secret_store_for(backend: &str) -> Result<Box<dyn SecretStore>, SecretStoreError> {
    if !KNOWN_SECRET_BACKENDS.contains(&backend) {
        return Err(SecretStoreError::UnknownBackend {
            requested: backend.to_owned(),
            known: KNOWN_SECRET_BACKENDS.join(", "),
        });
    }
    if backend == DEFAULT_SECRET_BACKEND {
        return Ok(Box::new(UnavailableSecretStore::default()));
    }
    // 平台不匹配的后端名：仍返回占位实现（认识但本平台未接），而不是 panic / 静默成功。
    let platform_matches = match backend {
        "os-keychain" => true,
        "macos-keychain" => cfg!(target_os = "macos"),
        "windows-credential-manager" => cfg!(target_os = "windows"),
        "secret-service" => cfg!(all(unix, not(target_os = "macos"))),
        // 已由 KNOWN_SECRET_BACKENDS 检查排除；防御性分支。
        _ => false,
    };
    let placeholder: &'static str = KNOWN_SECRET_BACKENDS
        .iter()
        .copied()
        .find(|known| *known == backend)
        .unwrap_or(DEFAULT_SECRET_BACKEND);
    if !platform_matches {
        return Ok(Box::new(UnavailableSecretStore::for_known_backend(
            placeholder,
        )));
    }
    match KeyringSecretStore::platform_store() {
        // `placeholder` 是从 KNOWN_SECRET_BACKENDS 查到的 &'static str（与 backend 同名）。
        Some(store) => Ok(Box::new(KeyringSecretStore::with_store(placeholder, store))),
        None => Ok(Box::new(UnavailableSecretStore::for_init_failure(
            placeholder,
        ))),
    }
}

/// 外部编辑器的角色（本机绑定：用哪个程序打开哪一类目标）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EditorRole {
    /// 波形编辑器。
    Waveform,
    /// 乐谱编辑器。
    Score,
    /// 采样切片 / 素材编辑器。
    Sample,
}

/// 一个外部编辑器的本机绑定。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalEditor {
    /// **绝对**路径（相对路径会被拒绝：它取决于启动目录，不是本机事实）。
    pub absolute_path: PathBuf,
    /// 启动参数（顺序是语义 ⇒ `Vec`）。
    #[serde(default)]
    pub arguments: Vec<String>,
}

impl ExternalEditor {
    /// 校验路径是绝对路径。
    ///
    /// # Errors
    ///
    /// 路径非绝对 ⇒ [`LocalConfigError::EditorPathNotAbsolute`]。
    pub fn validate(&self) -> Result<(), LocalConfigError> {
        if !self.absolute_path.is_absolute() {
            return Err(LocalConfigError::EditorPathNotAbsolute {
                path: self.absolute_path.clone(),
            });
        }
        Ok(())
    }
}

/// 本机声卡的物理端口绑定（`MODEL-ISO-001` 第 3 层）。
///
/// "物理端口"是**本机事实**：同一份工程在另一台机器上插口编号完全不同，
/// 因此这一层永远不能进工程文件。端口用 `BTreeMap<u32, String>` 表达：
/// 键是端口序号（确定性顺序），值是端口标识串。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioPortBinding {
    /// 输入设备标识（`None` = 未绑定，语义上等于"用系统默认"）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_device: Option<String>,
    /// 输出设备标识。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_device: Option<String>,
    /// 输入物理端口（序号 → 端口标识）。
    #[serde(default)]
    pub input_ports: BTreeMap<u32, String>,
    /// 输出物理端口（序号 → 端口标识）。
    #[serde(default)]
    pub output_ports: BTreeMap<u32, String>,
}

impl AudioPortBinding {
    /// 校验端口绑定自洽性。
    ///
    /// # Errors
    ///
    /// 设备名 / 端口名为空 ⇒ [`LocalConfigError::EmptyIdentifier`]。
    pub fn validate(&self) -> Result<(), LocalConfigError> {
        validate_optional_identifier("input_device", self.input_device.as_deref())?;
        validate_optional_identifier("output_device", self.output_device.as_deref())?;
        for port in self.input_ports.values() {
            validate_identifier("input_port", port)?;
        }
        for port in self.output_ports.values() {
            validate_identifier("output_port", port)?;
        }
        Ok(())
    }

    /// 是否一个端口都没绑定。
    #[must_use]
    pub fn is_unbound(&self) -> bool {
        self.input_device.is_none()
            && self.output_device.is_none()
            && self.input_ports.is_empty()
            && self.output_ports.is_empty()
    }
}

/// **第 3 层：本机配置**（`MODEL-ISO-001`）。
///
/// 落盘位置在**工程之外**（[`LocalMachineConfig::default_path`] ⇒ `~/.yeban/config.json`），
/// 权限 `0600`（[`LocalMachineConfig::save_to`]）。凭据只以 [`SecretRef`] 指针形式出现。
///
/// `#[serde(deny_unknown_fields)]` 是刻意的：本文件由本实现独占写入，
/// 多出未知字段只可能意味着"被手改"或"来自未来版本" ⇒ **拒绝**而不是静默丢弃。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalMachineConfig {
    /// 本机配置 schema 版本（[`LOCAL_CONFIG_VERSION`]）。
    pub version: u32,
    /// 声卡物理端口绑定。
    pub audio_binding: AudioPortBinding,
    /// 外部编辑器角色 → 绝对路径绑定。
    pub external_editors: BTreeMap<EditorRole, ExternalEditor>,
    /// 云端服务商名 → **密钥链引用指针**（绝不含密钥本体）。
    pub cloud_tokens: BTreeMap<String, SecretRef>,
}

impl Default for LocalMachineConfig {
    /// 空配置（未绑定任何设备 / 编辑器 / 凭据）。
    fn default() -> Self {
        Self {
            version: LOCAL_CONFIG_VERSION,
            audio_binding: AudioPortBinding::default(),
            external_editors: BTreeMap::new(),
            cloud_tokens: BTreeMap::new(),
        }
    }
}

impl LocalMachineConfig {
    /// 某个主目录下的配置文件路径（`<home>/.yeban/config.json`）。
    #[must_use]
    pub fn path_for_home(home: &Path) -> PathBuf {
        home.join(LOCAL_CONFIG_DIR_NAME)
            .join(LOCAL_CONFIG_FILE_NAME)
    }

    /// 本机默认配置文件路径。
    ///
    /// Unix 用 `HOME`，Windows 用 `USERPROFILE`；两者都没有 ⇒
    /// [`LocalConfigError::HomeUnknown`]（**不**回退到当前目录 —— 那会把本机配置
    /// 悄悄写进工程目录，正是 `MODEL-ISO-001` 禁止的形态）。
    ///
    /// # Errors
    ///
    /// 主目录未知 ⇒ [`LocalConfigError::HomeUnknown`]。
    pub fn default_path() -> Result<PathBuf, LocalConfigError> {
        home_dir()
            .map(|home| Self::path_for_home(&home))
            .ok_or(LocalConfigError::HomeUnknown)
    }

    /// 结构校验（读取与写入**都**走这一步）。
    ///
    /// # Errors
    ///
    /// - 版本超出 [`LOCAL_CONFIG_VERSION`] ⇒ [`LocalConfigError::UnsupportedConfigVersion`]；
    /// - 声卡绑定非法 ⇒ [`LocalConfigError::EmptyIdentifier`]；
    /// - 外部编辑器路径非绝对 ⇒ [`LocalConfigError::EditorPathNotAbsolute`]；
    /// - 服务商名为空 ⇒ [`LocalConfigError::EmptyIdentifier`]。
    pub fn validate(&self) -> Result<(), LocalConfigError> {
        if self.version > LOCAL_CONFIG_VERSION {
            return Err(LocalConfigError::UnsupportedConfigVersion {
                found: self.version,
                supported: LOCAL_CONFIG_VERSION,
            });
        }
        self.audio_binding.validate()?;
        for editor in self.external_editors.values() {
            editor.validate()?;
        }
        for provider in self.cloud_tokens.keys() {
            validate_identifier("provider", provider)?;
        }
        Ok(())
    }

    /// 确定性 JSON 字节（校验通过才序列化）。
    ///
    /// # Errors
    ///
    /// 校验失败或 serde 失败时返回 [`LocalConfigError`]。
    pub fn to_json(&self) -> Result<Vec<u8>, LocalConfigError> {
        self.validate()?;
        serde_json::to_vec(self).map_err(|error| LocalConfigError::Json {
            detail: error.to_string(),
        })
    }

    /// 从 JSON 字节读取（反序列化后**必须**通过校验）。
    ///
    /// # Errors
    ///
    /// serde 失败或校验失败时返回 [`LocalConfigError`]。
    pub fn from_json(bytes: &[u8]) -> Result<Self, LocalConfigError> {
        let config: Self =
            serde_json::from_slice(bytes).map_err(|error| LocalConfigError::Json {
                detail: error.to_string(),
            })?;
        config.validate()?;
        Ok(config)
    }

    /// 把配置写到 `path`，权限 `0600`（Unix）。
    ///
    /// 目录用 `0700` 创建。创建文件时就用 `0600`（**不是**先建再 chmod：那会留下
    /// 一个权限过宽的时间窗），并且**额外**显式 `set_permissions(0600)` ——
    /// `OpenOptions::mode` 只对**新建**生效，对已存在（可能过宽）的文件是空转。
    ///
    /// # Errors
    ///
    /// 路径无父目录、配置非法、或 IO 失败时返回 [`LocalConfigError`]。
    pub fn save_to(&self, path: &Path) -> Result<(), LocalConfigError> {
        let bytes = self.to_json()?;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .ok_or_else(|| LocalConfigError::NoParentDirectory {
                path: path.to_path_buf(),
            })?;
        create_private_dir(parent, path)?;

        // ⭐ 原子落盘（T-FIX-1014）：写**同目录**唯一临时文件并 `sync_all`，再 `rename`
        // 原子替换目标。这样写入中断 / 磁盘满只会留下一个可丢弃的 `.tmp.` 文件，`path`
        // 上的旧配置**不会被截断成半截**（旧实现 `truncate(true)` 原地覆写有此风险）。
        // `create_new` 保证临时文件不覆盖他人；Unix 用 `mode(0600)` 从创建起就收紧，
        // 非 Unix 不提供等价收紧（由 [`file_permission_tightening_is_supported`]
        // 的 `false` 如实上报）。
        // ⚠ 为什么不用 `std::fs::write`：它写完就返回、**不调用 `sync_all`**
        // ⇒ 数据只到内核页缓存 ⇒ 掉电可能丢。`sync_all` 是**跨平台** std API
        // （Windows 上是 `FlushFileBuffers`）⇒ 这里 ⛔ 不需要平台分支、⛔ 不需要新依赖。
        static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let file_name = path
            .file_name()
            .unwrap_or_else(|| std::ffi::OsStr::new("config.json"));
        let mut tmp_name = std::ffi::OsString::from(".");
        tmp_name.push(file_name);
        tmp_name.push(format!(".tmp.{}.{seq}", std::process::id()));
        let tmp_path = parent.join(tmp_name);

        // 每臂都走完整的原子序列：临时文件写满 + fsync + rename 替换。失败只清理
        // 临时文件，目标 `path` 始终是完整旧配置。两臂各自 fsync，不因平台丢落盘。

        #[cfg(unix)]
        {
            use std::io::Write as _;
            use std::os::unix::fs::OpenOptionsExt as _;

            let staged = (|| -> std::io::Result<()> {
                let mut file = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(LOCAL_CONFIG_FILE_MODE)
                    .open(&tmp_path)?;
                file.write_all(&bytes)?;
                file.sync_all()
            })();
            if let Err(source) = staged {
                let _ = std::fs::remove_file(&tmp_path);
                return Err(LocalConfigError::Io {
                    path: path.to_path_buf(),
                    source,
                });
            }
            // 显式收紧：rename 后权限随 inode 一起带过去，目标即被收紧到 0600。
            if let Err(e) = set_file_mode(&tmp_path, LOCAL_CONFIG_FILE_MODE) {
                let _ = std::fs::remove_file(&tmp_path);
                return Err(e);
            }
            if let Err(source) = std::fs::rename(&tmp_path, path) {
                let _ = std::fs::remove_file(&tmp_path);
                return Err(LocalConfigError::Io {
                    path: path.to_path_buf(),
                    source,
                });
            }
        }
        #[cfg(not(unix))]
        {
            use std::io::Write as _;

            // ⭐ 与 unix 臂同一条原子序列：`OpenOptions`（⛔ 不带 `mode` —— 非 Unix
            // 没有 POSIX 权限位）⇒ `write_all` ⇒ `sync_all` ⇒ `rename`。
            // ⚠ 不用 `std::fs::write`：它写完就返回、⛔ 不调用 `sync_all`（数据只到
            // 页缓存）；`sync_all` 是跨平台 std API（Windows = `FlushFileBuffers`）。
            // 权限收紧在非 Unix 做不到，由
            // [`file_permission_tightening_is_supported`]（`false`）如实上报。
            let staged = (|| -> std::io::Result<()> {
                let mut file = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&tmp_path)?;
                file.write_all(&bytes)?;
                file.sync_all()
            })();
            if let Err(source) = staged {
                let _ = std::fs::remove_file(&tmp_path);
                return Err(LocalConfigError::Io {
                    path: path.to_path_buf(),
                    source,
                });
            }
            if let Err(source) = std::fs::rename(&tmp_path, path) {
                let _ = std::fs::remove_file(&tmp_path);
                return Err(LocalConfigError::Io {
                    path: path.to_path_buf(),
                    source,
                });
            }
        }
        Ok(())
    }

    /// 从 `path` 读取配置（**不**检查 / 不修改权限：读取路径上的静默 chmod
    /// 会掩盖"这份文件曾被别人读过"的事实，权限由 [`Self::save_to`] 与判据负责）。
    ///
    /// # Errors
    ///
    /// IO、serde 或校验失败时返回 [`LocalConfigError`]。
    pub fn load_from(path: &Path) -> Result<Self, LocalConfigError> {
        let bytes = std::fs::read(path).map_err(|source| LocalConfigError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Self::from_json(&bytes)
    }
}

/// 读取本机默认配置文件。
///
/// # Errors
///
/// 主目录未知、IO、serde 或校验失败时返回 [`LocalConfigError`]。
pub fn load_default() -> Result<LocalMachineConfig, LocalConfigError> {
    LocalMachineConfig::load_from(&LocalMachineConfig::default_path()?)
}

/// 主目录探测：Unix 看 `HOME`，Windows 看 `USERPROFILE`。
fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE").map(PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
    }
}

/// 建一个私有目录（Unix `0700`）。
fn create_private_dir(dir: &Path, path: &Path) -> Result<(), LocalConfigError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;

        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true).mode(LOCAL_CONFIG_DIR_MODE);
        builder.create(dir).map_err(|source| LocalConfigError::Io {
            path: path.to_path_buf(),
            source,
        })
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir).map_err(|source| LocalConfigError::Io {
            path: path.to_path_buf(),
            source,
        })
    }
}

/// ⚠ ⭐ **非 Unix 上本函数⛔ 不存在** —— 因为**调用点本身在 `#[cfg(unix)]` 块内**
/// （见 `save_to`：收紧只在 Unix 代码路径上发生）。
///
/// ⚠ ⭐ **实测教训（windows 腿、R510）**：本函数**曾**有一个 `#[cfg(not(unix))]` 臂返回
/// `Ok(())`，而它**永远没有调用者** ⇒ 在 Windows 上被 `-D dead-code` 判为**死代码**、
/// 整个 `yeban-model` **编不过**。⭐ 故：**不要在非 Unix 侧为它加臂** ——
/// **没有调用者的臂只会变成死代码**；⭐ 非 Unix 的"未收紧"由
/// [`file_permission_tightening_is_supported`]（`false`）**如实上报**。
/// ⚠ ⛔ 也别用 `#[allow(dead_code)]` 掩盖：那只是把死代码留下来（装饰）。
///
/// 保留下面这份 `#[cfg(unix)]` 实现即可。
#[cfg(unix)]
fn set_file_mode(path: &Path, mode: u32) -> Result<(), LocalConfigError> {
    use std::os::unix::fs::PermissionsExt as _;

    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).map_err(|source| {
        LocalConfigError::Io {
            path: path.to_path_buf(),
            source,
        }
    })
}

/// 非空校验（`None` 合法）。
fn validate_optional_identifier(
    field: &'static str,
    value: Option<&str>,
) -> Result<(), LocalConfigError> {
    if let Some(value) = value {
        validate_identifier(field, value)?;
    }
    Ok(())
}

/// 非空 + 无控制字符校验。
fn validate_identifier(field: &'static str, value: &str) -> Result<(), LocalConfigError> {
    if value.is_empty() {
        return Err(LocalConfigError::EmptyIdentifier { field });
    }
    if let Some(ch) = value.chars().find(|c| c.is_control()) {
        return Err(LocalConfigError::IdentifierForbiddenChar { field, ch });
    }
    Ok(())
}
