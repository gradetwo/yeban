//! MCP 安全模型：Bearer Token、POSIX `0600` 令牌文件、六级权限作用域 [ARCH-SEC-002, MUST-GATE-009]。

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fmt;
#[cfg(any(unix, windows))]
use std::fs;
#[cfg(unix)]
use std::io::Read as _;
#[cfg(any(unix, windows))]
use std::io::Write as _;
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::FILE_ALL_ACCESS;

use serde::{Deserialize, Serialize};

use crate::jsonrpc::{FORBIDDEN, UNAUTHORIZED};

/// 令牌的原始熵字节数（256 bit）[ARCH-SEC-002]。
pub const TOKEN_BYTES: usize = 32;

/// 令牌的规范文本长度（32 字节 = 64 位小写十六进制）。
pub const TOKEN_HEX_LEN: usize = 64;

/// `Authorization` 头的方案名（RFC 6750；比较时大小写不敏感）。
pub const BEARER_SCHEME: &str = "Bearer";

/// 令牌文件所在目录名（`~` 之下）。
pub const TOKEN_DIR_NAME: &str = ".yeban";

/// 令牌文件名。
pub const TOKEN_FILE_NAME: &str = "session.token";

/// 令牌文件的强制权限位（POSIX `0600`）[ARCH-SEC-002]。
pub const TOKEN_FILE_MODE: u32 = 0o600;

/// 令牌目录的强制权限位（POSIX `0700`）。
pub const TOKEN_DIR_MODE: u32 = 0o700;

/// Unix 上的操作系统熵源路径。
pub const OS_ENTROPY_PATH: &str = "/dev/urandom";

/// 原子落盘用的临时文件**中缀**（`session.token.tmp-{pid}-{nonce}`）。
#[cfg(any(unix, windows))]
const TOKEN_TEMP_INFIX: &str = ".tmp-";

/// 进程内临时文件序号（保证同一 PID 的多次 `save` 不会撞名）。
#[cfg(any(unix, windows))]
static TOKEN_TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// `O_NOFOLLOW` 的 ABI 值，交给 [`std::os::unix::fs::OpenOptionsExt::custom_flags`]。
#[cfg(target_os = "linux")]
const O_NOFOLLOW_FLAG: i32 = libc::O_NOFOLLOW;
#[cfg(all(unix, not(target_os = "linux")))]
const O_NOFOLLOW_FLAG: i32 = 0;

/// 安全模型相关的错误。
#[derive(Debug, thiserror::Error)]
pub enum SecurityError {
    /// 令牌文本不是 64 位十六进制。
    #[error("令牌格式非法: 期望 {TOKEN_HEX_LEN} 位十六进制 (256-bit), 实际 {actual} 位")]
    MalformedToken {
        /// 实际长度。
        actual: usize,
    },
    /// 令牌文件存在，但内容**不是**一个可用的令牌（空文件 / 只有空白）。
    #[error(
        "令牌文件 `{path}` 存在但不是可用令牌 ({reason}): 拒绝使用; \
         确认没有进程正在使用该令牌后删除它, 下次启动会重新生成"
    )]
    MalformedTokenFile {
        /// 文件路径。
        path: String,
        /// 具体原因（空文件 / 只有空白 / 长度不对 / 含非十六进制字符）。
        reason: String,
    },
    /// 令牌文件权限不是 `0600`。
    #[error("令牌文件权限不安全: `{path}` 是 {mode:o}, 必须恰好是 {expected:o}")]
    InsecureTokenPermissions {
        /// 文件路径。
        path: String,
        /// 实际权限位。
        mode: u32,
        /// 期望权限位。
        expected: u32,
    },
    /// 令牌路径是符号链接（拒绝跟随，避免被替换成别的文件）。
    #[error("令牌路径 `{path}` 是符号链接: 拒绝读写")]
    TokenPathIsSymlink {
        /// 文件路径。
        path: String,
    },
    /// 非 Unix 平台无法校验 POSIX 权限位。
    #[error("非 Unix 平台不支持 POSIX 0600 权限校验: 明确拒绝而不是静默放过")]
    UnsupportedPlatform,
    /// 找不到家目录（`HOME` / `USERPROFILE` 都未设置或为空）。
    #[error("无法定位家目录 (HOME / USERPROFILE 均未设置): 拒绝把令牌写入共享临时目录")]
    HomeDirectoryUnavailable,
    /// 令牌路径不是"打开那一刻就固定下来"的普通文件。
    #[error("令牌路径 `{path}` 不是稳定的普通文件: {reason}")]
    NotARegularFile {
        /// 文件路径。
        path: String,
        /// 具体原因（非普通文件 / 检查后被替换）。
        reason: String,
    },
    /// 令牌文件 I/O 失败。
    #[error("令牌文件 I/O 失败 (`{path}`): {source}")]
    Io {
        /// 文件路径。
        path: String,
        /// 底层错误。
        source: std::io::Error,
    },
    /// 无法从操作系统熵源取字节。
    #[error("无法从操作系统熵源读取: {0}")]
    EntropyUnavailable(String),
    /// 未知权限作用域。
    #[error("未知权限作用域 `{name}`; 合法值: {expected}")]
    UnknownScope {
        /// 传入的名字。
        name: String,
        /// 合法值清单。
        expected: String,
    },
}

/// 六级权限作用域 [ARCH-SEC-002]。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Scope {
    /// `ui:read`：只读审查控件树几何尺寸与文本。
    UiRead,
    /// `ui:screenshot`：读取离屏光栅化 Framebuffer PNG 截图。
    UiScreenshot,
    /// `ui:inject`：模拟键盘鼠标事件注入 —— **生产环境硬编码封禁**。
    UiInject,
    /// `app:save`：触发工程落盘。
    AppSave,
    /// `app:reload-engine`：触发引擎快照重新加载。
    AppReloadEngine,
    /// `app:admin`：全量乐理意图操作、音符增删、分支合并与离线母带渲染（不含原生库加载）。
    AppAdmin,
    /// `app:native`：高危原生动态库/插件/ARA 加载权限，须显式授予，不由 `app:admin` 隐式蕴含。
    AppNative,
}

impl Scope {
    /// 七个作用域，规范顺序。
    pub const ALL: [Self; 7] = [
        Self::UiRead,
        Self::UiScreenshot,
        Self::UiInject,
        Self::AppSave,
        Self::AppReloadEngine,
        Self::AppAdmin,
        Self::AppNative,
    ];

    /// 规范字符串（`ui:read` 等）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UiRead => "ui:read",
            Self::UiScreenshot => "ui:screenshot",
            Self::UiInject => "ui:inject",
            Self::AppSave => "app:save",
            Self::AppReloadEngine => "app:reload-engine",
            Self::AppAdmin => "app:admin",
            Self::AppNative => "app:native",
        }
    }

    /// 解析规范字符串（`ui:read` 等）。大小写敏感：scope 是安全边界，不做模糊匹配。
    pub fn parse(name: &str) -> Result<Self, SecurityError> {
        Self::ALL
            .into_iter()
            .find(|scope| scope.as_str() == name)
            .ok_or_else(|| SecurityError::UnknownScope {
                name: name.to_owned(),
                expected: Self::ALL
                    .iter()
                    .map(|scope| scope.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
            })
    }

    /// `true` 表示该作用域在**生产模式**下必须被硬拒绝 [ARCH-SEC-002]。
    #[must_use]
    pub const fn is_production_forbidden(self) -> bool {
        matches!(self, Self::UiInject)
    }

    /// `true` 表示这是"本机界面能力"作用域（`ui:*`）。
    #[must_use]
    pub const fn is_ui(self) -> bool {
        matches!(self, Self::UiRead | Self::UiScreenshot | Self::UiInject)
    }

    /// `true` 表示这是领域意图 API 的作用域（`app:*`）。
    #[must_use]
    pub const fn is_app(self) -> bool {
        !self.is_ui()
    }
}

impl fmt::Display for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 一组已授予的作用域。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ScopeSet(BTreeSet<Scope>);

impl ScopeSet {
    /// 空集合（什么都不授权）。
    #[must_use]
    pub fn empty() -> Self {
        Self(BTreeSet::new())
    }

    /// 全部六级作用域。
    #[must_use]
    pub fn all() -> Self {
        Self(Scope::ALL.into_iter().collect())
    }

    /// 由若干作用域构造。
    pub fn from_scopes(scopes: impl IntoIterator<Item = Scope>) -> Self {
        Self(scopes.into_iter().collect())
    }

    /// 解析逗号分隔的作用域清单（`"ui:read,app:save"`）。
    pub fn parse_list(text: &str) -> Result<Self, SecurityError> {
        let mut set = BTreeSet::new();
        for item in text.split(',') {
            let item = item.trim();
            if item.is_empty() {
                continue;
            }
            set.insert(Scope::parse(item)?);
        }
        Ok(Self(set))
    }

    /// 是否包含该作用域（精确包含）。
    #[must_use]
    pub fn contains(&self, scope: Scope) -> bool {
        self.0.contains(&scope)
    }

    /// **授权判定**：这组作用域是否足以执行需要 `required` 的操作。
    #[must_use]
    pub fn grants(&self, required: Scope) -> bool {
        if self.contains(required) {
            return true;
        }
        if required.is_ui() || matches!(required, Scope::AppNative) {
            return false;
        }
        self.contains(Scope::AppAdmin)
    }

    /// 作用域个数。
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// 是否为空。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// 按规范顺序迭代。
    pub fn iter(&self) -> impl Iterator<Item = Scope> + '_ {
        self.0.iter().copied()
    }

    /// 规范字符串，逗号分隔、规范顺序。
    #[must_use]
    pub fn to_spec_string(&self) -> String {
        self.iter().map(Scope::as_str).collect::<Vec<_>>().join(",")
    }
}

/// 运行模式 [ARCH-SEC-002]：生产模式是**默认**，测试模式必须被显式打开。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RunMode {
    /// 生产模式（默认）：`ui:inject` 硬禁。
    #[default]
    Production,
    /// 测试模式：仅允许 `ui:inject`，必须由显式开关打开。
    Test,
}

impl RunMode {
    /// 由显式 `--test-mode` / `YEBAN_MCP_TEST_MODE` 开关得到运行模式。
    #[must_use]
    pub const fn from_test_flag(flag: bool) -> Self {
        if flag { Self::Test } else { Self::Production }
    }

    /// 规范字符串。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Production => "production",
            Self::Test => "test",
        }
    }

    /// 是否是生产模式。
    #[must_use]
    pub const fn is_production(self) -> bool {
        matches!(self, Self::Production)
    }
}

/// 请求到达本进程的通道。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    /// 标准输入输出（形态 B；进程边界即能力边界）。
    Stdio,
    /// 环回 HTTP（形态 A）。
    Http,
}

impl Channel {
    /// 规范字符串。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stdio => "stdio",
            Self::Http => "http",
        }
    }
}

/// 请求携带的凭据。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Credential<'a> {
    /// 完全没有 `Authorization` 头（HTTP 上就是这个形状）。
    Missing,
    /// 有 `Authorization` 头，但不是 `Bearer <token>`。
    Malformed(&'a str),
    /// 合法的 `Bearer <token>`，token 文本待比对。
    Bearer(&'a str),
    /// 同进程 stdio：没有 HTTP 头，凭据是"我就在这个进程里"。
    LocalProcess,
}

impl<'a> Credential<'a> {
    /// 严格解析 `Authorization` 头的值。
    #[must_use]
    pub fn parse_header(value: &'a str) -> Self {
        let parts: Vec<&str> = value.split_whitespace().collect();
        match parts.as_slice() {
            [scheme, token] if scheme.eq_ignore_ascii_case(BEARER_SCHEME) => Self::Bearer(token),
            _ => Self::Malformed(value),
        }
    }

    /// 凭据种类名（用于错误对象 `data`）。
    #[must_use]
    pub const fn kind(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Malformed(_) => "malformed",
            Self::Bearer(_) => "bearer",
            Self::LocalProcess => "local-process",
        }
    }
}

/// 一次请求的完整鉴权上下文。
#[derive(Clone, Debug)]
pub struct AuthContext<'a> {
    /// 通道。
    pub channel: Channel,
    /// 凭据。
    pub credential: Credential<'a>,
    /// 调用方被授予的作用域。
    pub granted: ScopeSet,
    /// 运行模式。
    pub mode: RunMode,
}

impl<'a> AuthContext<'a> {
    /// 由 `Authorization` 头的原始值构造（传输层唯一入口）。
    #[must_use]
    pub fn from_headers(
        channel: Channel,
        authorization: Option<&'a str>,
        granted: ScopeSet,
        mode: RunMode,
    ) -> Self {
        let credential = match authorization {
            Some(value) => Credential::parse_header(value),
            None => match channel {
                Channel::Stdio => Credential::LocalProcess,
                Channel::Http => Credential::Missing,
            },
        };
        Self {
            channel,
            credential,
            granted,
            mode,
        }
    }

    /// HTTP 形态。
    #[must_use]
    pub fn http(authorization: Option<&'a str>, granted: ScopeSet, mode: RunMode) -> Self {
        Self::from_headers(Channel::Http, authorization, granted, mode)
    }

    /// stdio 形态。
    #[must_use]
    pub fn stdio(authorization: Option<&'a str>, granted: ScopeSet, mode: RunMode) -> Self {
        Self::from_headers(Channel::Stdio, authorization, granted, mode)
    }
}

/// 拒绝理由。每一个都能映射到明确的 HTTP 状态码与 JSON-RPC 错误码。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Denial {
    /// 缺少 `Authorization` 头。
    MissingToken,
    /// `Authorization` 头不是合法 Bearer 形状。
    MalformedAuthorization,
    /// token 不匹配。
    InvalidToken,
    /// 该通道不接受这种凭据（例如 HTTP 上声称"我就是本进程"）。
    CredentialNotAcceptedOnChannel {
        /// 通道。
        channel: Channel,
        /// 凭据种类。
        credential: &'static str,
    },
    /// 作用域不足。
    InsufficientScope {
        /// 需要的作用域。
        required: Scope,
        /// 实际授予的作用域（规范顺序）。
        granted: ScopeSet,
    },
    /// 该作用域在生产模式下被硬禁（`ui:inject`）。
    ForbiddenInProduction {
        /// 被禁的作用域。
        scope: Scope,
        /// 实际运行模式。
        mode: RunMode,
    },
}

impl Denial {
    /// 稳定的机器可读种类名（进 JSON-RPC 错误对象的 `data.kind`）。
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::MissingToken => "missing-token",
            Self::MalformedAuthorization => "malformed-authorization",
            Self::InvalidToken => "invalid-token",
            Self::CredentialNotAcceptedOnChannel { .. } => "credential-not-accepted",
            Self::InsufficientScope { .. } => "insufficient-scope",
            Self::ForbiddenInProduction { .. } => "forbidden-in-production",
        }
    }

    /// HTTP 状态码：**401 全部集中在"凭据"上，403 全部集中在"授权"上**。
    #[must_use]
    pub const fn http_status(&self) -> u16 {
        match self {
            Self::MissingToken
            | Self::MalformedAuthorization
            | Self::InvalidToken
            | Self::CredentialNotAcceptedOnChannel { .. } => 401,
            Self::InsufficientScope { .. } | Self::ForbiddenInProduction { .. } => 403,
        }
    }

    /// JSON-RPC 错误码。
    #[must_use]
    pub const fn rpc_code(&self) -> i64 {
        if self.http_status() == 401 {
            UNAUTHORIZED
        } else {
            FORBIDDEN
        }
    }

    /// 人话信息。
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::MissingToken => {
                "缺少 Authorization 头: 必须是 `Authorization: Bearer <TOKEN>`".to_owned()
            }
            Self::MalformedAuthorization => {
                "Authorization 头形状非法: 只接受 `Bearer <TOKEN>`".to_owned()
            }
            Self::InvalidToken => "Bearer Token 不匹配".to_owned(),
            Self::CredentialNotAcceptedOnChannel {
                channel,
                credential,
            } => format!(
                "通道 `{}` 不接受凭据 `{credential}`: HTTP 形态必须携带 Bearer Token",
                channel.as_str()
            ),
            Self::InsufficientScope { required, granted } => format!(
                "作用域不足: 需要 `{required}`, 实际授予 [{}]",
                granted.to_spec_string()
            ),
            Self::ForbiddenInProduction { scope, mode } => format!(
                "作用域 `{scope}` 在 `{}` 模式下被硬禁 (仅测试模式可开)",
                mode.as_str()
            ),
        }
    }

    /// 错误对象的 `data` 载荷。
    #[must_use]
    pub fn data(&self) -> serde_json::Value {
        let mut map = serde_json::Map::new();
        map.insert("kind".to_owned(), self.kind().into());
        map.insert("httpStatus".to_owned(), self.http_status().into());
        match self {
            Self::InsufficientScope { required, granted } => {
                map.insert("requiredScope".to_owned(), required.as_str().into());
                map.insert("grantedScopes".to_owned(), granted.to_spec_string().into());
            }
            Self::ForbiddenInProduction { scope, mode } => {
                map.insert("scope".to_owned(), scope.as_str().into());
                map.insert("mode".to_owned(), mode.as_str().into());
            }
            Self::CredentialNotAcceptedOnChannel {
                channel,
                credential,
            } => {
                map.insert("channel".to_owned(), channel.as_str().into());
                map.insert("credential".to_owned(), (*credential).into());
            }
            Self::MissingToken | Self::MalformedAuthorization | Self::InvalidToken => {
                map.insert(
                    "hint".to_owned(),
                    "服务器不会在缺少/错误 token 时回退放开".into(),
                );
            }
        }
        serde_json::Value::Object(map)
    }
}

impl fmt::Display for Denial {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message())
    }
}

/// 令牌的熵来源（用于让"高熵"这件事可核验，而不是一句口头保证）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntropySource {
    /// 操作系统熵源（Unix 上是 `/dev/urandom`）。
    OsRandom,
    /// 确定性回退：splitmix64 混合 `SystemTime` 纳秒 + PID + 栈地址 + 原子计数器。
    DeterministicFallback,
}

impl EntropySource {
    /// 规范字符串。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OsRandom => "os-random",
            Self::DeterministicFallback => "deterministic-fallback",
        }
    }
}

/// 一次令牌生成的结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeneratedToken {
    /// 生成的令牌。
    pub token: BearerToken,
    /// 熵来源。
    pub source: EntropySource,
}

/// 256-bit Bearer Token。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BearerToken(String);

impl BearerToken {
    /// 生成一个新的 256-bit 令牌 [ARCH-SEC-002]（**fail-closed**）。
    #[must_use]
    pub fn generate() -> GeneratedToken {
        Self::try_generate().expect(
            "OS 熵源不可用: 拒绝生成确定性弱令牌 (fail-closed); 如需可恢复错误请用 try_generate",
        )
    }

    /// 生成令牌的可恢复版本：熵源失败返回 [`SecurityError::EntropyUnavailable`]。
    pub fn try_generate() -> Result<GeneratedToken, SecurityError> {
        Self::try_generate_with(fill_os_random)
    }

    /// [`Self::try_generate`] 的可注入内核：把熵源做成参数，好让回归测试能
    fn try_generate_with(
        fill: impl FnOnce(&mut [u8]) -> Result<(), SecurityError>,
    ) -> Result<GeneratedToken, SecurityError> {
        let mut bytes = [0_u8; TOKEN_BYTES];
        fill(&mut bytes)?;
        Ok(GeneratedToken {
            token: Self(bytes_to_hex(&bytes)),
            source: EntropySource::OsRandom,
        })
    }

    /// 由规范文本解析令牌（接受大小写十六进制，规范化成小写）。
    pub fn parse(text: &str) -> Result<Self, SecurityError> {
        let text = text.trim();
        if text.len() != TOKEN_HEX_LEN {
            return Err(SecurityError::MalformedToken { actual: text.len() });
        }
        if !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(SecurityError::MalformedToken { actual: text.len() });
        }
        Ok(Self(text.to_ascii_lowercase()))
    }

    /// 规范文本（64 位小写十六进制）。
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// **常量时间**比较（不因前缀相同而提前返回）。
    #[must_use]
    pub fn ct_eq(&self, candidate: &str) -> bool {
        let expected = self.0.as_bytes();
        let candidate = candidate.as_bytes();
        if expected.len() != candidate.len() {
            return false;
        }
        let mut diff = 0_u8;
        for (left, right) in expected.iter().zip(candidate.iter()) {
            diff |= left ^ right;
        }
        diff == 0
    }
}

impl fmt::Debug for BearerToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "BearerToken(<redacted {} hex chars>)", self.0.len())
    }
}

/// 凭据校验：**唯一的 token 判定入口**。
pub fn authenticate(
    expected: &BearerToken,
    credential: Credential<'_>,
    channel: Channel,
) -> Result<(), Denial> {
    match credential {
        Credential::Missing => Err(Denial::MissingToken),
        Credential::Malformed(_) => Err(Denial::MalformedAuthorization),
        Credential::LocalProcess => {
            if channel == Channel::Http {
                Err(Denial::CredentialNotAcceptedOnChannel {
                    channel,
                    credential: credential.kind(),
                })
            } else {
                Ok(())
            }
        }
        Credential::Bearer(candidate) => {
            if expected.ct_eq(candidate) {
                Ok(())
            } else {
                Err(Denial::InvalidToken)
            }
        }
    }
}

/// **唯一授权入口**：先硬禁判定，再 token，再 scope。
pub fn authorize(
    expected: &BearerToken,
    context: &AuthContext<'_>,
    required: Scope,
) -> Result<(), Denial> {
    if required.is_production_forbidden() && context.mode.is_production() {
        return Err(Denial::ForbiddenInProduction {
            scope: required,
            mode: context.mode,
        });
    }
    authenticate(expected, context.credential, context.channel)?;
    if context.granted.grants(required) {
        Ok(())
    } else {
        Err(Denial::InsufficientScope {
            required,
            granted: context.granted.clone(),
        })
    }
}

/// 家目录解析（问题报告 ⑤ / T-FIX-32）：`HOME` → `USERPROFILE`。
fn home_dir() -> Result<PathBuf, SecurityError> {
    home_dir_from(
        std::env::var_os("HOME").as_deref(),
        std::env::var_os("USERPROFILE").as_deref(),
    )
}

/// [`home_dir`] 的可注入内核：纯函数，接收两级候选环境变量，好让回归测试
fn home_dir_from(
    home: Option<&OsStr>,
    userprofile: Option<&OsStr>,
) -> Result<PathBuf, SecurityError> {
    resolve_home_dir(home, userprofile).ok_or(SecurityError::HomeDirectoryUnavailable)
}

/// [`home_dir`] 的纯函数本体：依次取第一个**非空**候选，全缺返回 `None`（fail-closed）。
fn resolve_home_dir(home: Option<&OsStr>, userprofile: Option<&OsStr>) -> Option<PathBuf> {
    for candidate in [home, userprofile] {
        if let Some(value) = candidate
            && !value.is_empty()
        {
            return Some(PathBuf::from(value));
        }
    }
    None
}

/// `~/.yeban/session.token` 的读写（POSIX `0600`）[ARCH-SEC-002]。
#[derive(Clone, Debug)]
pub struct TokenFile {
    path: PathBuf,
}

impl TokenFile {
    /// 指定路径。
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// 规范默认路径 `~/.yeban/session.token`。
    pub fn default_path() -> Result<PathBuf, SecurityError> {
        Ok(home_dir()?.join(TOKEN_DIR_NAME).join(TOKEN_FILE_NAME))
    }

    /// 规范默认位置的令牌文件。
    pub fn at_default_path() -> Result<Self, SecurityError> {
        Ok(Self::new(Self::default_path()?))
    }

    /// 文件路径。
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 写入令牌，权限强制 `0600`（目录 `0700`）。
    #[cfg(unix)]
    pub fn save(&self, token: &BearerToken) -> Result<(), SecurityError> {
        use std::os::unix::fs::PermissionsExt as _;

        let path_text = self.path.display().to_string();
        let io = |source: std::io::Error| SecurityError::Io {
            path: path_text.clone(),
            source,
        };
        let parent = self
            .path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        fs::create_dir_all(&parent).map_err(io)?;
        fs::set_permissions(&parent, fs::Permissions::from_mode(TOKEN_DIR_MODE)).map_err(io)?;

        let temp = parent.join(format!(
            "{TOKEN_FILE_NAME}{TOKEN_TEMP_INFIX}{}-{:x}",
            std::process::id(),
            TOKEN_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));

        if let Err(source) = self.write_temp_then_replace(&temp, token) {
            let _ = fs::remove_file(&temp);
            return Err(SecurityError::Io {
                path: path_text,
                source,
            });
        }

        match fs::File::open(&parent) {
            Ok(handle) => handle.sync_all().map_err(io)?,
            Err(source) => return Err(io(source)),
        }
        Ok(())
    }

    /// 第 1、2、3 步的本体：写临时文件 → `sync_all` → 同目录 `rename`。
    #[cfg(unix)]
    fn write_temp_then_replace(&self, temp: &Path, token: &BearerToken) -> std::io::Result<()> {
        use std::os::unix::fs::OpenOptionsExt as _;

        {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(TOKEN_FILE_MODE)
                .open(temp)?;
            file.write_all(token.expose().as_bytes())?;
            file.write_all(b"\n")?;
            file.sync_all()?;
        }
        fs::rename(temp, &self.path)
    }

    /// Windows：用 owner-only ACL **等价**落实 `0600`，收不紧就 fail-closed。
    #[cfg(windows)]
    pub fn save(&self, token: &BearerToken) -> Result<(), SecurityError> {
        let path_text = self.path.display().to_string();
        let io = |source: std::io::Error| SecurityError::Io {
            path: path_text.clone(),
            source,
        };
        let parent = self
            .path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        fs::create_dir_all(&parent).map_err(io)?;

        let temp = parent.join(format!(
            "{TOKEN_FILE_NAME}{TOKEN_TEMP_INFIX}{}-{:x}",
            std::process::id(),
            TOKEN_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));

        let written = (|| -> Result<(), SecurityError> {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .access_mode(FILE_ALL_ACCESS)
                .create_new(true)
                .open(&temp)
                .map_err(io)?;
            file.write_all(token.expose().as_bytes()).map_err(io)?;
            file.write_all(b"\n").map_err(io)?;
            file.sync_all().map_err(io)?;

            let handle = win_acl::file_handle(&file);
            win_acl::restrict_owner_read_handle(handle, &self.path)?;
            if !win_acl::is_owner_only_handle(handle, &self.path)? {
                return Err(SecurityError::InsecureTokenPermissions {
                    path: path_text.clone(),
                    mode: 0,
                    expected: TOKEN_FILE_MODE,
                });
            }
            drop(file);
            win_acl::replace_atomically(&temp, &self.path)
        })();

        if written.is_err() {
            let _ = fs::remove_file(&temp);
        }
        written
    }

    /// 非 Unix / 非 Windows 平台：明确拒绝，不静默放过。
    #[cfg(all(not(unix), not(windows)))]
    pub fn save(&self, _token: &BearerToken) -> Result<(), SecurityError> {
        Err(SecurityError::UnsupportedPlatform)
    }

    /// 读取令牌，并**校验**权限位恰好是 `0600`。
    #[cfg(unix)]
    pub fn load(&self) -> Result<BearerToken, SecurityError> {
        use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _};
        let path_text = self.path.display().to_string();
        let io = |source: std::io::Error| SecurityError::Io {
            path: path_text.clone(),
            source,
        };

        let path_meta = fs::symlink_metadata(&self.path).map_err(io)?;
        if path_meta.file_type().is_symlink() {
            return Err(SecurityError::TokenPathIsSymlink { path: path_text });
        }

        let mut file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(O_NOFOLLOW_FLAG)
            .open(&self.path)
            .map_err(io)?;

        let meta = file.metadata().map_err(io)?;
        if !meta.file_type().is_file() {
            return Err(SecurityError::NotARegularFile {
                path: path_text,
                reason: String::from("令牌路径不是普通文件"),
            });
        }
        if (meta.dev(), meta.ino()) != (path_meta.dev(), path_meta.ino()) {
            return Err(SecurityError::NotARegularFile {
                path: path_text,
                reason: String::from("令牌文件在权限检查与打开之间被替换"),
            });
        }
        let mode = meta.permissions().mode() & 0o777;
        if mode != TOKEN_FILE_MODE {
            return Err(SecurityError::InsecureTokenPermissions {
                path: path_text,
                mode,
                expected: TOKEN_FILE_MODE,
            });
        }

        let mut text = String::new();
        file.read_to_string(&mut text).map_err(io)?;
        if text.trim().is_empty() {
            return Err(SecurityError::MalformedTokenFile {
                path: path_text,
                reason: if text.is_empty() {
                    String::from("空文件")
                } else {
                    String::from("只有空白字符")
                },
            });
        }
        BearerToken::parse(&text)
    }

    /// Windows：读取令牌，并在**同一个文件句柄**上完成安全判定。
    #[cfg(windows)]
    pub fn load(&self) -> Result<BearerToken, SecurityError> {
        let path_text = self.path.display().to_string();
        let text = win_acl::read_verified(&self.path)?;
        if text.trim().is_empty() {
            return Err(SecurityError::MalformedTokenFile {
                path: path_text,
                reason: if text.is_empty() {
                    String::from("空文件")
                } else {
                    String::from("只有空白字符")
                },
            });
        }
        BearerToken::parse(&text)
    }

    /// 非 Unix / 非 Windows 平台：明确拒绝，不静默放过。
    #[cfg(all(not(unix), not(windows)))]
    pub fn load(&self) -> Result<BearerToken, SecurityError> {
        Err(SecurityError::UnsupportedPlatform)
    }

    /// 读取已有令牌；不存在则生成并落盘。
    pub fn load_or_create(&self) -> Result<(BearerToken, bool), SecurityError> {
        self.load_or_rotate(None, false)
    }

    /// 强制轮换令牌：生成新 256-bit 令牌并原子覆盖落盘。
    pub fn rotate(&self) -> Result<BearerToken, SecurityError> {
        let generated = BearerToken::try_generate()?;
        self.save(&generated.token)?;
        Ok(generated.token)
    }

    /// 读取已有令牌；当 `force_rotate` 为真、文件不存在、或文件修改时间超过 `max_age` 时轮换并落盘。
    ///
    /// 通过同目录 `.lock` 锁文件串行化并发 `--print-token` 调用，避免多个进程各自铸造令牌后相互覆盖。
    /// 返回 `(token, rotated_or_created)`。
    pub fn load_or_rotate(
        &self,
        max_age: Option<std::time::Duration>,
        force_rotate: bool,
    ) -> Result<(BearerToken, bool), SecurityError> {
        let _lock = TokenFileLock::acquire(&self.path)?;
        if force_rotate {
            return Ok((self.rotate()?, true));
        }
        match self.load() {
            Ok(token) => {
                if let Some(ttl) = max_age
                    && let Ok(meta) = fs::metadata(&self.path)
                    && let Ok(modified) = meta.modified()
                {
                    let expired = match std::time::SystemTime::now().duration_since(modified) {
                        Ok(age) => age >= ttl,
                        Err(_) => false,
                    };
                    if expired {
                        return Ok((self.rotate()?, true));
                    }
                }
                Ok((token, false))
            }
            Err(SecurityError::Io { source, .. })
                if source.kind() == std::io::ErrorKind::NotFound =>
            {
                Ok((self.rotate()?, true))
            }
            Err(error) => Err(error),
        }
    }
}

/// 同目录兄弟锁文件守卫（串行化并发 `TokenFile::load_or_rotate`）。
struct TokenFileLock {
    lock_path: PathBuf,
}

impl TokenFileLock {
    fn acquire(token_path: &Path) -> Result<Self, SecurityError> {
        let mut lock_os = token_path.as_os_str().to_os_string();
        lock_os.push(".lock");
        let lock_path = PathBuf::from(lock_os);
        if let Some(parent) = lock_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|source| SecurityError::Io {
                path: parent.display().to_string(),
                source,
            })?;
        }
        let max_wait = std::time::Duration::from_secs(15);
        let stale_after = std::time::Duration::from_secs(30);
        let started = std::time::Instant::now();
        loop {
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock_path)
            {
                Ok(mut file) => {
                    let _ = file.write_all(std::process::id().to_string().as_bytes());
                    return Ok(Self { lock_path });
                }
                Err(err)
                    if err.kind() == std::io::ErrorKind::AlreadyExists
                        || (cfg!(windows)
                            && err.kind() == std::io::ErrorKind::PermissionDenied) =>
                {
                    if let Ok(meta) = fs::metadata(&lock_path)
                        && let Ok(modified) = meta.modified()
                        && std::time::SystemTime::now()
                            .duration_since(modified)
                            .is_ok_and(|age| age >= stale_after)
                    {
                        let _ = fs::remove_file(&lock_path);
                        continue;
                    }
                    if started.elapsed() >= max_wait {
                        return Err(SecurityError::Io {
                            path: lock_path.display().to_string(),
                            source: std::io::Error::new(
                                std::io::ErrorKind::TimedOut,
                                "timed out acquiring token file lock",
                            ),
                        });
                    }
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(source) => {
                    return Err(SecurityError::Io {
                        path: lock_path.display().to_string(),
                        source,
                    });
                }
            }
        }
    }
}

impl Drop for TokenFileLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.lock_path);
    }
}

/// 填充操作系统熵源（Unix）。
#[cfg(unix)]
pub fn fill_os_random(buf: &mut [u8]) -> Result<(), SecurityError> {
    let mut file = fs::File::open(OS_ENTROPY_PATH)
        .map_err(|error| SecurityError::EntropyUnavailable(error.to_string()))?;
    file.read_exact(buf)
        .map_err(|error| SecurityError::EntropyUnavailable(error.to_string()))
}

/// 非 Unix 平台没有统一的熵源路径。
#[cfg(all(not(unix), not(windows)))]
pub fn fill_os_random(_buf: &mut [u8]) -> Result<(), SecurityError> {
    Err(SecurityError::UnsupportedPlatform)
}

/// Windows 上的 OS 熵源。
#[cfg(windows)]
pub fn fill_os_random(buf: &mut [u8]) -> Result<(), SecurityError> {
    getrandom::fill(buf).map_err(|error| SecurityError::EntropyUnavailable(error.to_string()))
}

/// Windows 上"`0600` 等价"的唯一实现点。
#[cfg(windows)]
#[allow(unsafe_code)]
mod win_acl {
    use std::fs::File;
    use std::io::{self, Read};
    use std::mem::size_of;
    use std::os::windows::ffi::OsStrExt as _;
    use std::os::windows::fs::OpenOptionsExt as _;
    use std::os::windows::io::AsRawHandle as _;
    use std::path::Path;
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree};
    use windows_sys::Win32::Security::Authorization::{
        DENY_ACCESS, EXPLICIT_ACCESS_W, GRANT_ACCESS, GetExplicitEntriesFromAclW, GetSecurityInfo,
        SE_FILE_OBJECT, SetEntriesInAclW, SetSecurityInfo, TRUSTEE_IS_SID, TRUSTEE_IS_USER,
    };
    use windows_sys::Win32::Security::{
        ACE_HEADER, ACL, ACL_SIZE_INFORMATION, AclSizeInformation, DACL_SECURITY_INFORMATION,
        EqualSid, GetAce, GetAclInformation, GetSecurityDescriptorControl,
        GetSecurityDescriptorDacl, GetTokenInformation, INHERITED_ACE, NO_INHERITANCE,
        PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SE_DACL_PROTECTED,
        TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileInformationByHandle, MOVEFILE_REPLACE_EXISTING,
        MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    use super::{SecurityError, TOKEN_FILE_MODE};

    fn io_error(path: &Path, message: impl Into<String>) -> SecurityError {
        SecurityError::Io {
            path: path.display().to_string(),
            source: io::Error::other(message.into()),
        }
    }

    fn last_error(path: &Path, what: impl Into<String>) -> SecurityError {
        let what = what.into();
        SecurityError::Io {
            path: path.display().to_string(),
            source: io::Error::other(format!("{what}: {}", io::Error::last_os_error())),
        }
    }

    fn status_error(path: &Path, what: impl Into<String>, status: u32) -> SecurityError {
        let what = what.into();
        SecurityError::Io {
            path: path.display().to_string(),
            source: io::Error::other(format!(
                "{what}: {}",
                io::Error::from_raw_os_error(status as i32)
            )),
        }
    }

    pub(super) fn file_handle(file: &File) -> HANDLE {
        file.as_raw_handle() as HANDLE
    }

    /// 当前进程令牌里的用户 SID；它的缓冲区必须和 `sid` 一起活到 ACL 调用结束。
    #[allow(dead_code)]
    struct CurrentSid {
        buffer: Vec<usize>,
        sid: PSID,
    }

    fn current_sid(path: &Path) -> Result<CurrentSid, SecurityError> {
        let mut token: HANDLE = null_mut();
        // SAFETY: `GetCurrentProcess()` returns the pseudo-handle for the current process,
        // and `&mut token` is a valid out-pointer for `OpenProcessToken`.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(last_error(path, "OpenProcessToken 失败"));
        }
        let result = current_sid_inner(token, path);
        // SAFETY: `token` was opened by `OpenProcessToken` above and is closed exactly once.
        unsafe {
            CloseHandle(token);
        }
        result
    }

    fn current_sid_inner(token: HANDLE, path: &Path) -> Result<CurrentSid, SecurityError> {
        let mut needed = 0u32;
        // SAFETY: Passing a null buffer with length 0 queries the required byte size into `needed`.
        let status = unsafe { GetTokenInformation(token, TokenUser, null_mut(), 0, &mut needed) };
        if status == 0 && needed == 0 {
            return Err(last_error(path, "GetTokenInformation(TokenUser) 失败"));
        }
        let units = (needed as usize).div_ceil(size_of::<usize>()).max(1);
        let mut buffer = vec![0usize; units];
        let mut written = 0u32;
        // SAFETY: `buffer` is usize-aligned and has at least `needed` writable bytes.
        if unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                needed,
                &mut written,
            )
        } == 0
        {
            return Err(last_error(path, "GetTokenInformation(TokenUser) 读取失败"));
        }
        if written < size_of::<TOKEN_USER>() as u32 {
            return Err(io_error(path, "TokenUser 返回长度不足"));
        }
        // SAFETY: `buffer` is usize-aligned (>= align_of::<TOKEN_USER>()) and `GetTokenInformation`
        // wrote at least `size_of::<TOKEN_USER>()` initialized bytes into it.
        let user = unsafe { &*(buffer.as_ptr() as *const TOKEN_USER) };
        if user.User.Sid.is_null() {
            return Err(io_error(path, "TokenUser 返回空 SID"));
        }
        Ok(CurrentSid {
            buffer,
            sid: user.User.Sid,
        })
    }

    fn is_reparse_or_directory(path: &Path, attributes: u32) -> Result<(), SecurityError> {
        if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(SecurityError::TokenPathIsSymlink {
                path: path.display().to_string(),
            });
        }
        if attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
            return Err(SecurityError::NotARegularFile {
                path: path.display().to_string(),
                reason: String::from("令牌路径不是普通文件"),
            });
        }
        Ok(())
    }

    /// 用一次 `CreateFileW` 打开，禁止跟随 reparse point，并在同一个句柄上验属性。
    pub(super) fn open_no_reparse(path: &Path) -> Result<File, SecurityError> {
        let mut options = std::fs::OpenOptions::new();
        options
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        let file = options.open(path).map_err(|source| SecurityError::Io {
            path: path.display().to_string(),
            source,
        })?;
        // SAFETY: `BY_HANDLE_FILE_INFORMATION` is a plain Win32 C struct where all-zero is valid.
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: `file_handle(&file)` is a live Win32 file handle and `&mut info` is valid.
        if unsafe { GetFileInformationByHandle(file_handle(&file), &mut info) } == 0 {
            return Err(last_error(path, "GetFileInformationByHandle 失败"));
        }
        is_reparse_or_directory(path, info.dwFileAttributes)?;
        Ok(file)
    }

    /// 只读打开后在同一句柄上验属性 + ACL；测试与 `TokenFile::load` 共用。
    pub(super) fn read_verified(path: &Path) -> Result<String, SecurityError> {
        let file = open_no_reparse(path)?;
        read_verified_file(file, path)
    }

    fn read_verified_file(mut file: File, path: &Path) -> Result<String, SecurityError> {
        if !is_owner_only_handle(file_handle(&file), path)? {
            return Err(SecurityError::InsecureTokenPermissions {
                path: path.display().to_string(),
                mode: 0,
                expected: TOKEN_FILE_MODE,
            });
        }
        let mut text = String::new();
        file.read_to_string(&mut text)
            .map_err(|source| SecurityError::Io {
                path: path.display().to_string(),
                source,
            })?;
        Ok(text)
    }

    /// 在同一个临时文件句柄上设 DACL：只给当前用户 SID `FILE_GENERIC_READ`。
    pub(super) fn restrict_owner_read_handle(
        handle: HANDLE,
        path: &Path,
    ) -> Result<(), SecurityError> {
        let user = current_sid(path)?;
        // SAFETY: `EXPLICIT_ACCESS_W` is a plain Win32 C struct where all-zero is valid.
        let mut entry: EXPLICIT_ACCESS_W = unsafe { std::mem::zeroed() };
        entry.grfAccessPermissions = FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE;
        entry.grfAccessMode = GRANT_ACCESS;
        entry.grfInheritance = NO_INHERITANCE;
        entry.Trustee.pMultipleTrustee = null_mut();
        entry.Trustee.MultipleTrusteeOperation = 0;
        entry.Trustee.TrusteeForm = TRUSTEE_IS_SID;
        entry.Trustee.TrusteeType = TRUSTEE_IS_USER;
        entry.Trustee.ptstrName = user.sid as *mut u16;

        let mut new_acl: *mut ACL = null_mut();
        // SAFETY: `&entry` points to 1 initialized `EXPLICIT_ACCESS_W` whose SID outlives this call,
        // and `&mut new_acl` receives the `LocalAlloc`-allocated ACL.
        let status = unsafe { SetEntriesInAclW(1, &entry, null(), &mut new_acl) };
        if status != 0 {
            return Err(status_error(path, "SetEntriesInAclW 失败", status));
        }
        // SAFETY: `handle` is a valid open file handle and `new_acl` was returned by `SetEntriesInAclW`.
        let status = unsafe {
            SetSecurityInfo(
                handle,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                new_acl,
                null_mut(),
            )
        };
        if !new_acl.is_null() {
            // SAFETY: `new_acl` was allocated by `SetEntriesInAclW` and is freed exactly once.
            unsafe {
                LocalFree(new_acl as HLOCAL);
            }
        }
        if status != 0 {
            return Err(status_error(path, "SetSecurityInfo 失败", status));
        }
        let _ = &user.buffer;
        Ok(())
    }

    /// 读回 DACL：DACL protected、无继承 ACE，且 allow ACE 只有当前用户 SID。
    pub(super) fn is_owner_only_handle(handle: HANDLE, path: &Path) -> Result<bool, SecurityError> {
        let user = current_sid(path)?;
        let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
        let mut dacl: *mut ACL = null_mut();
        // SAFETY: `handle` is a valid open file handle; `dacl` and `descriptor` are valid out-pointers.
        let status = unsafe {
            GetSecurityInfo(
                handle,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                &mut dacl,
                null_mut(),
                &mut descriptor,
            )
        };
        if status != 0 {
            return Err(status_error(path, "GetSecurityInfo 失败", status));
        }
        let result = is_owner_only_dacl(path, descriptor, dacl, &user);
        if !descriptor.is_null() {
            // SAFETY: `descriptor` was allocated by `GetSecurityInfo` and is freed exactly once.
            unsafe {
                LocalFree(descriptor as HLOCAL);
            }
        }
        let _ = &user.buffer;
        result
    }

    fn is_owner_only_dacl(
        path: &Path,
        descriptor: PSECURITY_DESCRIPTOR,
        dacl: *mut ACL,
        user: &CurrentSid,
    ) -> Result<bool, SecurityError> {
        if descriptor.is_null() {
            return Err(io_error(path, "GetSecurityInfo 返回空 security descriptor"));
        }
        let mut control = 0u16;
        let mut revision = 0u32;
        // SAFETY: `descriptor` is non-null and valid for the duration of `is_owner_only_dacl`.
        if unsafe { GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) } == 0 {
            return Err(last_error(path, "GetSecurityDescriptorControl 失败"));
        }
        if control & SE_DACL_PROTECTED == 0 {
            return Ok(false);
        }

        let mut present = 0i32;
        let mut defaulted = 0i32;
        let mut dacl_from_descriptor: *mut ACL = null_mut();
        // SAFETY: `descriptor` is valid and all out-pointers are stack-allocated.
        if unsafe {
            GetSecurityDescriptorDacl(
                descriptor,
                &mut present,
                &mut dacl_from_descriptor,
                &mut defaulted,
            )
        } == 0
        {
            return Err(last_error(path, "GetSecurityDescriptorDacl 失败"));
        }
        if present == 0 {
            return Ok(false);
        }
        let dacl = if dacl_from_descriptor.is_null() {
            dacl
        } else {
            dacl_from_descriptor
        };
        if dacl.is_null() {
            return Ok(false);
        }

        // 拒绝任何继承 ACE；protected 标志之外再钉一层。
        // SAFETY: `ACL_SIZE_INFORMATION` is a plain Win32 C struct where all-zero is valid.
        let mut info: ACL_SIZE_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: `dacl` is non-null and owned by `descriptor`, and `info` matches `AclSizeInformation`.
        if unsafe {
            GetAclInformation(
                dacl,
                &mut info as *mut _ as *mut _,
                size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            )
        } == 0
        {
            return Err(last_error(path, "GetAclInformation 失败"));
        }
        for index in 0..info.AceCount {
            let mut ace: *mut core::ffi::c_void = null_mut();
            // SAFETY: `index < info.AceCount` for the valid `dacl`.
            if unsafe { GetAce(dacl, index, &mut ace) } == 0 {
                return Err(last_error(path, "GetAce 失败"));
            }
            // SAFETY: Every ACE returned by `GetAce` starts with an initialized `ACE_HEADER`.
            let header = unsafe { &*(ace as *const ACE_HEADER) };
            if header.AceFlags & (INHERITED_ACE as u8) != 0 {
                return Ok(false);
            }
        }

        let mut count = 0u32;
        let mut entries: *mut EXPLICIT_ACCESS_W = null_mut();
        // SAFETY: `dacl` is valid; `count` and `entries` are valid out-pointers.
        let status = unsafe { GetExplicitEntriesFromAclW(dacl, &mut count, &mut entries) };
        if status != 0 {
            return Err(status_error(
                path,
                "GetExplicitEntriesFromAclW 失败",
                status,
            ));
        }
        let mut has_owner = false;
        let mut has_other_allow = false;
        for index in 0..count as usize {
            // SAFETY: `GetExplicitEntriesFromAclW` populated `count` contiguous `EXPLICIT_ACCESS_W` items.
            let entry = unsafe { &*entries.add(index) };
            if entry.grfAccessMode == DENY_ACCESS {
                continue;
            }
            if entry.Trustee.TrusteeForm != TRUSTEE_IS_SID || entry.Trustee.ptstrName.is_null() {
                has_other_allow = true;
                continue;
            }
            let sid = entry.Trustee.ptstrName as PSID;
            // SAFETY: `user.sid` is backed by `user.buffer` and `sid` is a valid non-null ACE SID.
            if unsafe { EqualSid(user.sid, sid) } == 0 {
                has_other_allow = true;
            } else if entry.grfAccessPermissions & FILE_GENERIC_READ == FILE_GENERIC_READ {
                has_owner = true;
            }
        }
        if !entries.is_null() {
            // SAFETY: `entries` was allocated by `GetExplicitEntriesFromAclW` and is freed once.
            unsafe {
                LocalFree(entries as HLOCAL);
            }
        }
        Ok(!has_other_allow && has_owner)
    }

    /// `MoveFileExW` 原子替换；temp 与目标同目录，目标不会出现缺失窗口。
    pub(super) fn replace_atomically(source: &Path, target: &Path) -> Result<(), SecurityError> {
        let source_wide: Vec<u16> = source
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let target_wide: Vec<u16> = target
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let flags = MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH;
        // SAFETY: `source_wide` and `target_wide` are NUL-terminated UTF-16 buffers valid for this call.
        if unsafe { MoveFileExW(source_wide.as_ptr(), target_wide.as_ptr(), flags) } == 0 {
            return Err(last_error(target, "MoveFileExW 原子替换失败"));
        }
        Ok(())
    }
}

/// 小写十六进制编码。
fn bytes_to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from_digit(u32::from(byte >> 4), 16).unwrap_or('0'));
        out.push(char::from_digit(u32::from(byte & 0x0f), 16).unwrap_or('0'));
    }
    out
}

#[cfg(test)]
mod token_rotation_tests {
    use super::*;

    #[test]
    fn token_file_rotate_and_ttl_expiry() {
        let dir =
            std::env::temp_dir().join(format!("yeban-mcp-token-rot-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        let file = TokenFile::new(dir.join("session.token"));
        let (first, created) = file.load_or_create().expect("first create");
        assert!(created);
        let (reused, rotated) = file.load_or_rotate(None, false).expect("reuse");
        assert!(!rotated);
        assert_eq!(first.expose(), reused.expose());

        let (forced, rotated) = file.load_or_rotate(None, true).expect("force rotate");
        assert!(rotated);
        assert_ne!(first.expose(), forced.expose());

        let (expired_new, rotated) = file
            .load_or_rotate(Some(std::time::Duration::ZERO), false)
            .expect("ttl rotate");
        assert!(rotated);
        assert_ne!(forced.expose(), expired_new.expose());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn token_file_concurrent_load_or_create_returns_single_token() {
        let dir =
            std::env::temp_dir().join(format!("yeban-mcp-token-conc-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("session.token");
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let p = path.clone();
                let b = std::sync::Arc::clone(&barrier);
                std::thread::spawn(move || {
                    b.wait();
                    TokenFile::new(p)
                        .load_or_rotate(None, false)
                        .expect("load_or_rotate")
                })
            })
            .collect();
        let results: Vec<_> = handles
            .into_iter()
            .map(|h| h.join().expect("join"))
            .collect();
        let created_count = results.iter().filter(|(_, created)| *created).count();
        assert_eq!(
            created_count, 1,
            "exactly one caller should create the token"
        );
        let expected = results[0].0.expose().to_owned();
        for (tok, _) in &results {
            assert_eq!(tok.expose(), expected);
        }
        let persisted = TokenFile::new(path).load().expect("persisted token");
        assert_eq!(persisted.expose(), expected);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn app_admin_does_not_implicitly_grant_app_native() {
        let admin_only = ScopeSet::from_scopes([Scope::AppAdmin]);
        assert!(admin_only.grants(Scope::AppSave));
        assert!(admin_only.grants(Scope::AppReloadEngine));
        assert!(!admin_only.grants(Scope::AppNative));
        let with_native = ScopeSet::from_scopes([Scope::AppAdmin, Scope::AppNative]);
        assert!(with_native.grants(Scope::AppNative));
        assert_eq!(Scope::parse("app:native").unwrap(), Scope::AppNative);
    }
}
