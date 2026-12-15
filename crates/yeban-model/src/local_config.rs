//! `LocalMachineConfig` —— **本机配置层**（`MODEL-ISO-001` 第 3 层）。
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use keyring_core::{Entry as KeyringEntry, Error as KeyringError};

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;
use zeroize::Zeroizing;

/// 本机配置目录名（相对用户主目录）。
pub const LOCAL_CONFIG_DIR_NAME: &str = ".yeban";

/// 本机配置文件名。
pub const LOCAL_CONFIG_FILE_NAME: &str = "config.json";

/// 本机配置的 schema 版本（独立于工程的 `PROJECT_SCHEMA_VERSION`）。
pub const LOCAL_CONFIG_VERSION: u32 = 1;

/// 本机配置文件权限（`0600`：仅属主可读写）—— **Unix 语义**。
#[cfg(unix)]
pub const LOCAL_CONFIG_FILE_MODE: u32 = 0o600;

/// 本机配置目录权限（`0700`：仅属主可进入）—— **Unix 语义**。
#[cfg(unix)]
pub const LOCAL_CONFIG_DIR_MODE: u32 = 0o700;

/// ⭐ 本编译目标上，**文件/目录权限收紧是否真的被应用**。
#[must_use]
pub const fn file_permission_tightening_is_supported() -> bool {
    cfg!(unix)
}

/// 密钥引用名长度上限（字节）。
pub const MAX_SECRET_REF_LEN: usize = 128;

/// 默认密钥后端名（= **不可用**）。
pub const DEFAULT_SECRET_BACKEND: &str = "unavailable";

/// 已登记（"名字认识"）的密钥后端。
pub const KNOWN_SECRET_BACKENDS: [&str; 5] = [
    "unavailable",
    "os-keychain",
    "macos-keychain",
    "windows-credential-manager",
    "secret-service",
];

/// 本机配置层的错误类型。
#[derive(Debug, Error)]
pub enum LocalConfigError {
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
    /// 外部编辑器路径不是绝对路径。
    #[error("external editor path `{path}` is not absolute")]
    EditorPathNotAbsolute {
        /// 被拒绝的路径。
        path: PathBuf,
    },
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
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SecretRef(String);

impl SecretRef {
    /// 校验并构造一个引用指针。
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
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::new(raw).map_err(serde::de::Error::custom)
    }
}

/// **密钥 material**：只存在于内存，**永不**落盘（`MODEL-ISO-001` 第 3 层）。
pub struct SecretMaterial {
    /// 密钥字节。除 [`SecretMaterial::expose`] 外没有任何出口。
    bytes: Zeroizing<Vec<u8>>,
}

impl SecretMaterial {
    /// 从原始字节构造。
    #[must_use]
    pub fn from_bytes(bytes: impl Into<Vec<u8>>) -> Self {
        Self {
            bytes: Zeroizing::new(bytes.into()),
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
        self.bytes.as_slice()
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
    #[error("secret backend `{backend}` call failed: {detail}")]
    BackendError {
        /// 后端名。
        backend: &'static str,
        /// 平台返回的真实原因。
        detail: String,
    },
}

/// OS 安全密钥链的**抽象边界**（`MODEL-ISO-001` 第 3 层）。
pub trait SecretStore {
    /// 后端名（用于错误信息与审计）。
    fn backend_name(&self) -> &'static str;

    /// 写入 / 覆盖一个条目。
    fn put(&self, reference: &SecretRef, material: &SecretMaterial)
    -> Result<(), SecretStoreError>;

    /// 读取一个条目。
    fn get(&self, reference: &SecretRef) -> Result<SecretMaterial, SecretStoreError>;

    /// 删除一个条目。
    fn delete(&self, reference: &SecretRef) -> Result<(), SecretStoreError>;
}

/// **默认的"不可用"后端**：每个方法都返回明确错误。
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
pub const KEYRING_SERVICE: &str = "yeban";

/// **OS 原生密钥链的真实后端**（T-FIX-2005300，关闭 notes N1）。
#[derive(Debug)]
pub struct KeyringSecretStore {
    /// 它实现的后端名（`os-keychain` / `macos-keychain` / …），用于错误信息与审计。
    backend: &'static str,
    /// 已打开的原生 store（构造时按平台选定；条目按调用逐个 `build`）。
    store: Arc<keyring_core::CredentialStore>,
}

impl KeyringSecretStore {
    /// 用调用方提供的 credential store 构造。
    #[must_use]
    pub fn with_store(backend: &'static str, store: Arc<keyring_core::CredentialStore>) -> Self {
        Self { backend, store }
    }

    /// 按当前平台打开原生 store；打不开时返回 `None`
    fn platform_store() -> Option<Arc<keyring_core::CredentialStore>> {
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
    let platform_matches = match backend {
        "os-keychain" => true,
        "macos-keychain" => cfg!(target_os = "macos"),
        "windows-credential-manager" => cfg!(target_os = "windows"),
        "secret-service" => cfg!(all(unix, not(target_os = "macos"))),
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
    pub fn default_path() -> Result<PathBuf, LocalConfigError> {
        home_dir()
            .map(|home| Self::path_for_home(&home))
            .ok_or(LocalConfigError::HomeUnknown)
    }

    /// 结构校验（读取与写入**都**走这一步）。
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
    pub fn to_json(&self) -> Result<Vec<u8>, LocalConfigError> {
        self.validate()?;
        serde_json::to_vec(self).map_err(|error| LocalConfigError::Json {
            detail: error.to_string(),
        })
    }

    /// 从 JSON 字节读取（反序列化后**必须**通过校验）。
    pub fn from_json(bytes: &[u8]) -> Result<Self, LocalConfigError> {
        let config: Self =
            serde_json::from_slice(bytes).map_err(|error| LocalConfigError::Json {
                detail: error.to_string(),
            })?;
        config.validate()?;
        Ok(config)
    }

    /// 把配置写到 `path`，权限 `0600`（Unix）。
    pub fn save_to(&self, path: &Path) -> Result<(), LocalConfigError> {
        let bytes = self.to_json()?;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .ok_or_else(|| LocalConfigError::NoParentDirectory {
                path: path.to_path_buf(),
            })?;
        create_private_dir(parent, path)?;

        static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let file_name = path
            .file_name()
            .unwrap_or_else(|| std::ffi::OsStr::new("config.json"));
        let mut tmp_name = std::ffi::OsString::from(".");
        tmp_name.push(file_name);
        tmp_name.push(format!(".tmp.{}.{seq}", std::process::id()));
        let tmp_path = parent.join(tmp_name);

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
    pub fn load_from(path: &Path) -> Result<Self, LocalConfigError> {
        let bytes = std::fs::read(path).map_err(|source| LocalConfigError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Self::from_json(&bytes)
    }
}

/// 读取本机默认配置文件。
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
