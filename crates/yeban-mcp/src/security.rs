//! MCP 安全模型：Bearer Token、POSIX `0600` 令牌文件、六级权限作用域 [ARCH-SEC-002, MUST-GATE-009]。
//!
//! 本模块只做**判定**，不做 I/O 之外的事，且判定全部是**纯函数 + 可断言判据**：
//!
//! | 红线 | 落点 |
//! | :--- | :--- |
//! | 网络监听默认关闭 | 不在本模块；见 [`crate::transport`] 与 `Cargo.toml` 的 `default = []` |
//! | 只允许绑 `127.0.0.1` | 不在本模块；见 [`crate::transport::http::assert_loopback`] |
//! | 256-bit 高熵 Token | [`BearerToken::generate`] + [`TokenFile`] |
//! | `~/.yeban/session.token` 权限 `0600` | [`TokenFile::save`] / [`TokenFile::load`] |
//! | 请求必须带 `Authorization: Bearer <TOKEN>` | [`authenticate`] / [`AuthContext::from_headers`] |
//! | 六级 scope + `ui:inject` 生产硬禁 | [`Scope`] / [`ScopeSet::grants`] / [`authorize`] |
//!
//! ## 为什么 token 与 scope 判定要在同一个纯函数里
//!
//! "缺 token 就放行"、"scope 不足就当没看见"、"生产环境把 `ui:inject` 放过去"
//! 这三类事故有一个共同形状：**判定散落在多个地方**，于是改一处漏一处。
//! 因此本模块把"这一条请求能不能做这件事"收敛成唯一入口：
//!
//! ```text
//! authenticate() -> authorize() -> ScopeSet::grants()
//! ```
//!
//! 传输层（stdio / HTTP）只能通过 [`AuthContext`] 表达"我看到的凭据是什么"，
//! **不能自己决定通过与否**。[`crate::dispatch::Dispatcher`] 也一样。
//!
//! ## 零新增依赖
//!
//! 高熵来源只读 Unix 的 `/dev/urandom`（纯 `std::fs`）；读不到时 **fail-closed**
//! 报错，不再退回确定性 splitmix64 混合器（`SystemTime` 纳秒 + PID + 栈地址 +
//! 原子计数器）—— 令牌是 UI 控制面的唯一凭据，弱令牌不可接受（T-FIX-32）。
//! Unix 不需要 `rand` / `getrandom`：`O_NOFOLLOW` 的取值**不再手写**，Linux 上
//! 直接取 `libc::O_NOFOLLOW`（工作区清单已登记、`Cargo.lock` 已有该包，见
//! [`O_NOFOLLOW_FLAG`] 的说明：同一面 `open` flag 的数值在 x86_64 是 `0x20000`、
//! aarch64 是 `0x8000`，手写字面量必然在某个架构上错，T-FIX-369）。Windows 使用工作区 `Cargo.lock`
//! 已有的 `getrandom 0.3.4`（OS 后端，不新增第三方包）填满 32 字节。
//! symlink / 检查后被替换 / 权限不是 `0600` 一律拒绝；非 Unix / 非 Windows 平台上
//! [`TokenFile::save`] / [`TokenFile::load`] 返回
//! [`SecurityError::UnsupportedPlatform`] —— **明确拒绝，而不是静默放过**。
//!
//! [PATCH] Windows 例外：它没有权限位，但**有 ACL**。因此 Windows 上用**同一个
//! 文件句柄**完成 `GetFileInformationByHandle` / `GetSecurityInfo` / `ReadFile`，
//! 保存时用 `SetEntriesInAclW` + `SetSecurityInfo` 构造只含当前用户 SID 的
//! allowlist DACL（当前用户读/写/删除，其他主体无 ACE），并置 protected；
//! 落盘用 `MoveFileExW(REPLACE_EXISTING | WRITE_THROUGH)` 原子替换 —— 语义
//! 等价于 `0600`，收不紧仍然 fail-closed。Windows 熵源改为 `getrandom`（OS
//! 播种，见 `fill_os_random` 的 Windows 实现说明）。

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
///
/// 与 `[ARCH-SEC-004]` 的 `.yeban.tmp-{ulid}` 同形：临时文件与目标**同目录**，
/// 因此 `rename` 是同目录内的原子替换，不可能 `EXDEV`。
#[cfg(any(unix, windows))]
const TOKEN_TEMP_INFIX: &str = ".tmp-";

/// 进程内临时文件序号（保证同一 PID 的多次 `save` 不会撞名）。
#[cfg(any(unix, windows))]
static TOKEN_TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// `O_NOFOLLOW` 的 ABI 值，交给 [`std::os::unix::fs::OpenOptionsExt::custom_flags`]。
///
/// **为什么取值来自 `libc` 而不是字面量**（T-FIX-369，`ISS-MWUTN3C2-C22217`）：
/// 同一面 `open` flag 的数值**按架构不同**，`0o400_000` 只是 x86 / x86_64 / sparc
/// 的取值；aarch64 / arm / powerpc / s390x 用 `0x8000`（= `0o100_000`），mips 用
/// `0x20000`，且 gnu 与 musl 之间还有不一致（见 `libc 0.2.190` 的
/// `unix/linux_like/linux/{gnu,musl}/**` 各自的 `O_NOFOLLOW` 定义）。原先手写的
/// `0o400_000` 在 aarch64 Linux 上等于 `O_DIRECT`，`open` 不返回 `ELOOP` ⇒
/// `nofollow_open_refuses_symlink_swap` 在该平台红、符号链接交换未被 flag 拦下。
///
/// 取 `libc::O_NOFOLLOW` 是"按目标架构 + 目标 C 库取值"的唯一稳妥做法，且不新增
/// 第三方包：`libc` 已在工作区 `Cargo.lock`（`0.2.190`，根清单
/// `[workspace.dependencies]` 已登记，管理侧 T-FIX-93 明文准许）。
///
/// 其余 Unix 平台**保留 0**：那几家的取值本仓没有实测证据（macOS 是 `0x100`、
/// FreeBSD 是 `0x200`……），本单只修 Linux 的错值，不顺带改动别的平台的既有行为。
/// 那些平台上 symlink 与"检查后替换"由 [`TokenFile::load`] 里 `symlink_metadata`
/// 与 fd `metadata` 的 `(dev, ino)` 对比兜底 —— 安全性不因 flag 缺省而下降。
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
    ///
    /// 这是"崩溃安全"的安全侧：`save` 的 `open(truncate)` 一返回，磁盘上就是 0 字节，
    /// 而 `exists()` 已经是真。把空文件当成"已有令牌"会静默换掉令牌。
    ///
    /// **fail closed**：拒绝，并且**不**替调用方删文件 —— 删掉一个可能正被另一个进程
    /// 使用的令牌文件必须由人（或运维脚本）显式决定。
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
    ///
    /// fail-closed：不回退共享临时目录，直接拒绝，避免令牌落到可预测的 `/tmp` 路径。
    #[error("无法定位家目录 (HOME / USERPROFILE 均未设置): 拒绝把令牌写入共享临时目录")]
    HomeDirectoryUnavailable,
    /// 令牌路径不是"打开那一刻就固定下来"的普通文件。
    ///
    /// 覆盖两种 fail-closed 情形：路径是 FIFO / 目录 / 设备（不是普通文件），
    /// 或 `symlink_metadata` 与 `open` 之间 inode 被换掉（TOCTOU）。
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
///
/// 枚举顺序**就是**规范里的顺序，`Ord` 因此与规范同序：`BTreeSet<Scope>` 的迭代
/// 顺序跨进程稳定（`MODEL-AST-003` 的确定性精神，红线 4）。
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
    /// `app:admin`：全量乐理意图操作、音符增删、分支合并与离线母带渲染。
    AppAdmin,
}

impl Scope {
    /// 六个作用域，规范顺序。
    pub const ALL: [Self; 6] = [
        Self::UiRead,
        Self::UiScreenshot,
        Self::UiInject,
        Self::AppSave,
        Self::AppReloadEngine,
        Self::AppAdmin,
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
        }
    }

    /// 解析规范字符串（`ui:read` 等）。大小写敏感：scope 是安全边界，不做模糊匹配。
    ///
    /// # Errors
    ///
    /// 传入的名字不在六级作用域内。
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
    ///
    /// 目前只有 `ui:inject`。它是纯函数：没有环境变量、没有编译期特性参与判断。
    #[must_use]
    pub const fn is_production_forbidden(self) -> bool {
        matches!(self, Self::UiInject)
    }

    /// `true` 表示这是"本机界面能力"作用域（`ui:*`）。
    ///
    /// `app:admin` **不**隐含 `ui:*` —— 领域 admin 与界面控制是两条独立的授权线。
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
///
/// 内部是 `BTreeSet`：迭代顺序确定（红线 4 的精神），错误信息里列出的 scope 顺序
/// 因此逐字节稳定，判据可以对着字符串断言。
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
    ///
    /// 空白项被忽略；空清单得到空集合。
    ///
    /// # Errors
    ///
    /// 任一项不是合法作用域。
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
    ///
    /// 规则（纯函数，三条）：
    ///
    /// 1. 精确包含 `required` ⇒ 通过；
    /// 2. `required` 是 `ui:*` ⇒ 只有精确包含才通过。**`app:admin` 不隐含界面控制**，
    ///    尤其不隐含 `ui:inject`（否则"硬封禁"就变成一句空话）；
    /// 3. `required` 是 `app:*` ⇒ `app:admin` 是超集（规范定义它是"全量"领域权限）。
    #[must_use]
    pub fn grants(&self, required: Scope) -> bool {
        if self.contains(required) {
            return true;
        }
        if required.is_ui() {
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
///
/// 这是传输层唯一能"表达"的东西 —— 它不能表达"通过"或"不通过"。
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
    ///
    /// 只接受"恰好两个 token，第一个大小写不敏感等于 `Bearer`"的形状。
    /// `Basic ...` / 空串 / `Bearer` 单独出现 / `Bearer  a b` 一律 `Malformed`。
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
    ///
    /// stdio 上"没有头"被解释为 [`Credential::LocalProcess`]；HTTP 上"没有头"
    /// 就是 [`Credential::Missing`]，会被 [`authenticate`] 直接拒掉。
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
    ///
    /// 缺失与错误 token 都返回 401 且不回退放开 —— 见 [`authenticate`]。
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
///
/// 规范文本形式是 **64 位小写十六进制**。`Debug` 被刻意脱敏 —— 令牌绝不能进日志。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BearerToken(String);

impl BearerToken {
    /// 生成一个新的 256-bit 令牌 [ARCH-SEC-002]（**fail-closed**）。
    ///
    /// 只走操作系统熵源；熵源不可用时**响亮 panic**，绝不退回确定性弱熵
    /// （时间 + PID + 栈地址是可预测的，不能当令牌）。 insecure 环境宁可起不来，
    /// 也不能产出可被预测的 Bearer Token。
    ///
    /// 需要可恢复错误时（如令牌文件落盘路径）用 [`Self::try_generate`]。
    ///
    /// # Panics
    ///
    /// 操作系统熵源不可用时 panic（fail-closed，绝不降级）。
    #[must_use]
    pub fn generate() -> GeneratedToken {
        Self::try_generate().expect(
            "OS 熵源不可用: 拒绝生成确定性弱令牌 (fail-closed); 如需可恢复错误请用 try_generate",
        )
    }

    /// 生成令牌的可恢复版本：熵源失败返回 [`SecurityError::EntropyUnavailable`]。
    ///
    /// 与 [`Self::generate`] 同样**只走 OS 熵**；区别是错误以 `Result` 返回而不是 panic。
    /// 生产路径（令牌文件 `load_or_create`）必须走这里，实现 fail-closed。
    ///
    /// # Errors
    ///
    /// 操作系统熵源不可用时返回 `EntropyUnavailable`。
    pub fn try_generate() -> Result<GeneratedToken, SecurityError> {
        Self::try_generate_with(fill_os_random)
    }

    /// [`Self::try_generate`] 的可注入内核：把熵源做成参数，好让回归测试能
    /// **确定性地**注入"熵源失败"（而不是去动全局的 `/dev/urandom`）。
    ///
    /// 熵失败一律 `?` 原样传播（fail-closed），绝不退回确定性弱熵。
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
    ///
    /// # Errors
    ///
    /// 长度不是 [`TOKEN_HEX_LEN`]，或含非十六进制字符。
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
        // 脱敏: 只暴露长度, 绝不暴露内容。
        write!(f, "BearerToken(<redacted {} hex chars>)", self.0.len())
    }
}

/// 凭据校验：**唯一的 token 判定入口**。
///
/// 规则（缺一不可）：
///
/// - 缺少 `Authorization` ⇒ [`Denial::MissingToken`]（401），**不回退放开**；
/// - 形状非法 ⇒ [`Denial::MalformedAuthorization`]（401）；
/// - HTTP 通道上的 `LocalProcess` 凭据 ⇒ [`Denial::CredentialNotAcceptedOnChannel`]（401）；
/// - 常量时间比对失败 ⇒ [`Denial::InvalidToken`]（401）。
///
/// # Errors
///
/// 上述任一条成立。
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
///
/// 顺序是刻意的：`ui:inject` 的生产硬禁**不依赖 token 是否正确**，
/// 因此"顺手拿个合法 token 去注入事件"在生产模式下也一定被拒。
///
/// # Errors
///
/// 生产模式下的 `ui:inject`、凭据不合法、作用域不足。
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
///
/// Windows 默认 PowerShell 会话里没有 `HOME`，惯例是 `USERPROFILE`；只认 `HOME`
/// 会让裸起 `yeban-mcp --stdio` 直接死在"无法定位家目录"。两级都缺失时
/// **fail-closed**：不再回退共享临时目录（那里路径可预测，令牌会被别的本地用户
/// 抢注/读取），而是明确报 [`SecurityError::HomeDirectoryUnavailable`]。
fn home_dir() -> Result<PathBuf, SecurityError> {
    home_dir_from(
        std::env::var_os("HOME").as_deref(),
        std::env::var_os("USERPROFILE").as_deref(),
    )
}

/// [`home_dir`] 的可注入内核：纯函数，接收两级候选环境变量，好让回归测试
/// 确定性地构造"两级全缺"而不改测试进程的真实环境变量。
fn home_dir_from(
    home: Option<&OsStr>,
    userprofile: Option<&OsStr>,
) -> Result<PathBuf, SecurityError> {
    resolve_home_dir(home, userprofile).ok_or(SecurityError::HomeDirectoryUnavailable)
}

/// [`home_dir`] 的纯函数本体：依次取第一个**非空**候选，全缺返回 `None`（fail-closed）。
///
/// 空串视为未设置：空 `HOME` 拼出的会是相对路径，令牌文件会落到当前目录 ——
/// 比报错更糟。**不再回退临时目录**：共享 `/tmp` 下路径可预测，令牌会被别的本地用户
/// 抢注/读取。拆成纯函数是为了让回退链在任何平台上都能被单测构造，
/// 不依赖测试进程真实改环境变量。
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
    ///
    /// 家目录按 [`home_dir`] 的解析链取（`HOME` → `USERPROFILE`）；两级都缺
    /// **响亮报错**，绝不落到共享临时目录（fail-closed）。
    ///
    /// # Errors
    ///
    /// `HOME` 与 `USERPROFILE` 都未设置 / 为空时返回 `HomeDirectoryUnavailable`。
    pub fn default_path() -> Result<PathBuf, SecurityError> {
        Ok(home_dir()?.join(TOKEN_DIR_NAME).join(TOKEN_FILE_NAME))
    }

    /// 规范默认位置的令牌文件。
    ///
    /// # Errors
    ///
    /// 同 [`TokenFile::default_path`]。
    pub fn at_default_path() -> Result<Self, SecurityError> {
        Ok(Self::new(Self::default_path()?))
    }

    /// 文件路径。
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 写入令牌，权限强制 `0600`（目录 `0700`）。
    ///
    /// ## 原子落盘（`[ARCH-SEC-004]` 的三阶段，本轮修复）
    ///
    /// 1. 同目录临时文件 `session.token.tmp-{pid}-{nonce}`，**创建时**就是 `0600`
    ///    （`OpenOptions::mode` + `create_new`，不是"先建宽权限再 `chmod`"）；
    /// 2. 写完 `token` + `\n` 之后 `sync_all()`（`fsync`），数据真正进非易失介质；
    /// 3. 同目录 `rename` 覆盖目标 —— 目标要么是**旧的完整文件**，要么是**新的完整文件**，
    ///    不存在"0 字节"或"半截"的中间态。
    ///
    /// 最后把**目录项**也 `fsync`（`[ARCH-SEC-004]` 第 3.5 步）。
    ///
    /// 格式**不变**：`64 位小写十六进制 + "\n"`（既有部署的旧令牌原样可读）。
    ///
    /// 已存在且权限宽松的目标会被**整份替换**成 `0600` 的新文件（不是原地 `chmod`）。
    ///
    /// ## 并发语义（多进程）
    ///
    /// 临时文件名含 PID 与进程内序号，因此两个进程**不会**撞名（`create_new` 只会
    /// 因自己重名而失败）。两个进程同时 `save` 是"后写者赢"，最后一个 `rename`
    /// 决定磁盘内容 —— 与修复前的"后写者赢（原地覆盖）"语义相同，但**任何一个进程
    /// 的任何时刻**读到的都是完整令牌，不会再读到半截文件。
    ///
    /// # Errors
    ///
    /// 非 Unix 平台返回 [`SecurityError::UnsupportedPlatform`]；I/O 失败。
    /// 失败路径会清掉本次的临时文件，**目标文件保持逐字节不变**。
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

        // 第 1 步: 同目录临时文件。`create_new` + `mode(0600)` ⇒ 文件**一出生**就是 0600。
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

        // 第 3.5 步: 目录项也要落盘, 否则"文件在了"这件事可能还只在页缓存里。
        match fs::File::open(&parent) {
            Ok(handle) => handle.sync_all().map_err(io)?,
            Err(source) => return Err(io(source)),
        }
        Ok(())
    }

    /// 第 1、2、3 步的本体：写临时文件 → `sync_all` → 同目录 `rename`。
    ///
    /// 返回 `std::io::Result` 而不是 [`SecurityError`]：错误路径由调用方统一带上路径
    /// （临时文件路径是诊断信息，目标路径才是运维要看的路径）。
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
            // `flush` 只把 `BufWriter` 之类的用户态缓冲交给内核；裸 `File` 本来就无缓冲。
            // 真正保证"数据进非易失介质"的是 `sync_all`（`fsync`）。
            file.sync_all()?;
        }
        fs::rename(temp, &self.path)
    }

    /// Windows：用 owner-only ACL **等价**落实 `0600`，收不紧就 fail-closed。
    ///
    /// POSIX 的 `0600` 在 Windows 上没有权限位可写，因此这里做的是**语义等价**
    /// 而不是放宽：
    /// 1. 同目录临时文件 `create_new`，写完 `sync_all()`（FlushFileBuffers 等价）；
    /// 2. 在**同一个临时文件句柄**上用 SID allowlist 设 DACL：只给当前用户
    ///    读/写/删除（至少含 `FILE_GENERIC_READ`），并置
    ///    `PROTECTED_DACL_SECURITY_INFORMATION`；
    /// 3. 仍在同一个句柄上读回 DACL 复核（[`win_acl::is_owner_only_handle`]）：
    ///    除当前用户 SID 的 allow ACE 外不能有第二个 allow ACE，DACL 必须
    ///    protected 且没有继承 ACE；
    /// 4. 复核通过后才关闭临时文件，用 `MoveFileExW(REPLACE_EXISTING |
    ///    WRITE_THROUGH)` 替换目标 —— 不再先 `remove_file` 再 `rename`。
    ///
    /// # Errors
    ///
    /// SID 取不到 / ACL 收不紧 / 原子替换失败 / I/O 失败。失败路径保留目标原文件。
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
    ///
    /// # Errors
    ///
    /// 永远返回 [`SecurityError::UnsupportedPlatform`]。
    #[cfg(all(not(unix), not(windows)))]
    pub fn save(&self, _token: &BearerToken) -> Result<(), SecurityError> {
        Err(SecurityError::UnsupportedPlatform)
    }

    /// 读取令牌，并**校验**权限位恰好是 `0600`。
    ///
    /// 内容校验是**全部**而非只看长度：空文件、只有空白、长度不对、含非十六进制字符
    /// 一律明确报错（空文件走 [`SecurityError::MalformedTokenFile`]，其余走
    /// [`SecurityError::MalformedToken`]）。**没有**"读不出来就当没有"的分支 ——
    /// 静默重新生成会换掉一个可能正被另一个进程使用的令牌。
    ///
    /// # Errors
    ///
    /// 非 Unix 平台、路径是符号链接、权限不是 `0600`、内容不是 64 位十六进制。
    #[cfg(unix)]
    pub fn load(&self) -> Result<BearerToken, SecurityError> {
        use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _};
        let path_text = self.path.display().to_string();
        let io = |source: std::io::Error| SecurityError::Io {
            path: path_text.clone(),
            source,
        };

        // 第 1 步（诊断 + 非 Linux 兜底）：按路径 lstat 一次，识别 symlink，并记下
        // (dev, ino)。这份元数据**不作为权限判据** —— 它会随路径被替换而过期。
        let path_meta = fs::symlink_metadata(&self.path).map_err(io)?;
        if path_meta.file_type().is_symlink() {
            return Err(SecurityError::TokenPathIsSymlink { path: path_text });
        }

        // 第 2 步（消除 TOCTOU 的核心）：O_NOFOLLOW 打开，拿到指向"打开那一刻那个
        // inode"的 fd；此后所有检查与读取都针对这个 fd，路径再被 rename / 换成
        // symlink 都不影响。即便某平台 O_NOFOLLOW_FLAG 为 0，第 3 步的 (dev, ino)
        // 对比仍会拒绝被替换的路径。
        let mut file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(O_NOFOLLOW_FLAG)
            .open(&self.path)
            .map_err(io)?;

        // 第 3 步：fd metadata（fstat）—— 类型、身份、权限都来自同一 inode。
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

        // 第 4 步：从 fd 读，而不是按路径 read_to_string —— 与第 2/3 步同一个 inode。
        let mut text = String::new();
        file.read_to_string(&mut text).map_err(io)?;
        // 空白文件**单独命名**，这样运维一眼能分辨"崩溃留空文件"与"文件被人塞了垃圾"。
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
    ///
    /// 判定对象与 Unix 那条逐字同义："这个文件是不是只有属主能读"。Windows
    /// 没有权限位，因此这里用 `GetSecurityInfo` 读回 DACL，按**当前用户 SID**
    /// 做 allowlist 判定；不再调用 `icacls`、也不再按路径二次 `read_to_string`。
    ///
    /// `open_no_reparse` 用一次 `CreateFileW`（Rust `OpenOptions`）打开，
    /// `FILE_FLAG_OPEN_REPARSE_POINT` + `FILE_ATTRIBUTE_REPARSE_POINT` 双重拒绝
    /// symlink/junction；之后的属性、ACL、内容读取全部针对同一个句柄。
    ///
    /// # Errors
    ///
    /// 路径是 reparse point、ACL 不是 owner-only、内容不是 64 位十六进制、I/O 失败。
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
    ///
    /// # Errors
    ///
    /// 永远返回 [`SecurityError::UnsupportedPlatform`]。
    #[cfg(all(not(unix), not(windows)))]
    pub fn load(&self) -> Result<BearerToken, SecurityError> {
        Err(SecurityError::UnsupportedPlatform)
    }

    /// 读取已有令牌；不存在则生成并落盘。
    ///
    /// 返回 `(令牌, 是否新建)`。
    ///
    /// ## 失败语义（T-FIX-135 收紧）
    ///
    /// 这里**不再**用 `exists()` 做安全判断：先直接 `load()`，只有底层
    /// `CreateFileW` 返回 `NotFound` 才生成新令牌；symlink / 悬空 symlink /
    /// 权限不安全 / 空文件 / 半截文件一律沿 `load()` 的错误返回，绝不静默重建。
    ///
    /// **为什么是拒绝而不是重新生成**：这个文件可能正被另一个进程（`yeban-app`
    /// 的 `--enable-ui-mcp-http`，或另一个 `yeban-mcp --enable-mcp-http`）用来鉴权。
    /// 静默换掉令牌会让那个进程的已授权客户端全部开始 401。拒绝是可恢复的：
    /// 人确认没有进程在用之后删掉文件，下次启动就重新生成（判据 D 钉住这条路）。
    ///
    /// # Errors
    ///
    /// 同 [`TokenFile::load`] / [`TokenFile::save`]。
    pub fn load_or_create(&self) -> Result<(BearerToken, bool), SecurityError> {
        match self.load() {
            Ok(token) => Ok((token, false)),
            Err(SecurityError::Io { source, .. })
                if source.kind() == std::io::ErrorKind::NotFound =>
            {
                // fail-closed: 熵源不可用时直接返回错误，绝不落盘弱令牌。
                let generated = BearerToken::try_generate()?;
                self.save(&generated.token)?;
                Ok((generated.token, true))
            }
            Err(error) => Err(error),
        }
    }
}

/// 填充操作系统熵源（Unix）。
///
/// # Errors
///
/// 打不开 / 读不满 [`OS_ENTROPY_PATH`]。
#[cfg(unix)]
pub fn fill_os_random(buf: &mut [u8]) -> Result<(), SecurityError> {
    let mut file = fs::File::open(OS_ENTROPY_PATH)
        .map_err(|error| SecurityError::EntropyUnavailable(error.to_string()))?;
    file.read_exact(buf)
        .map_err(|error| SecurityError::EntropyUnavailable(error.to_string()))
}

/// 非 Unix 平台没有统一的熵源路径。
///
/// # Errors
///
/// 永远返回 [`SecurityError::UnsupportedPlatform`]。
#[cfg(all(not(unix), not(windows)))]
pub fn fill_os_random(_buf: &mut [u8]) -> Result<(), SecurityError> {
    Err(SecurityError::UnsupportedPlatform)
}

/// Windows 上的 OS 熵源。
///
/// T-FIX-135 前这里用 `RandomState` 的 SipHash 输出拼字节；那只是一种
/// 带随机种子的哈希，不是 OS 的 256-bit 随机源。现在直接走 `getrandom`
/// 的 Windows 后端（BCryptGenRandom / RtlGenRandom），一次填满调用方给的
/// 整个缓冲区；失败 fail-closed，绝不退回确定性混合器。
///
/// # Errors
///
/// `getrandom` 返回错误（例如 Windows 随机源不可用）时返回
/// [`SecurityError::EntropyUnavailable`]。
#[cfg(windows)]
pub fn fill_os_random(buf: &mut [u8]) -> Result<(), SecurityError> {
    getrandom::fill(buf).map_err(|error| SecurityError::EntropyUnavailable(error.to_string()))
}

/// Windows 上"`0600` 等价"的唯一实现点。
///
/// T-FIX-135 把这条腿从 `icacls` 文本 + 主体名黑名单改成**句柄上的 SID
/// allowlist**：`GetSecurityInfo` 读 DACL，`GetExplicitEntriesFromAclW` 逐条
/// 比较当前用户 SID；保存时用 `SetEntriesInAclW` + `SetSecurityInfo` 只授
/// 当前用户读/写/删除，并置 protected。所有 unsafe 调用都关在这个模块里，
/// 外部只调用安全包装。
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

    /// 确定性 TOCTOU 回归钩子：打开后、读 ACL/内容前执行一次攻击动作。
    #[cfg(test)]
    pub(super) fn read_verified_with_hook(
        path: &Path,
        hook: impl FnOnce(),
    ) -> Result<String, SecurityError> {
        let file = open_no_reparse(path)?;
        hook();
        read_verified_file(file, path)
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

    /// 路径版，只给测试使用；内部仍是先打开句柄再判定。
    #[cfg(test)]
    pub(super) fn is_owner_only(path: &Path) -> Result<bool, SecurityError> {
        let file = open_no_reparse(path)?;
        is_owner_only_handle(file_handle(&file), path)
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

/// 进程内单调计数器；仅测试构建使用（生产 Windows 已走 OS 熵源）。
#[cfg(test)]
static TOKEN_COUNTER: AtomicU64 = AtomicU64::new(0);

/// 确定性回退熵源：splitmix64 混合"时间 + PID + 栈地址 + 计数器"。
///
/// T-FIX-32 起生产路径**不再**用它（熵失败 fail-closed，绝不降级），
/// 仅保留在测试构建里钉住历史混合器的可复现性，因此 `#[cfg(test)]` —— 生产
/// 二进制里彻底不含这条弱熵路径。
#[cfg(test)]
fn fill_deterministic(buf: &mut [u8]) {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |delta| delta.as_nanos() as u64);
    let pid = u64::from(std::process::id());
    let stack = &nanos as *const u64 as usize as u64;
    let counter = TOKEN_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut state = nanos
        ^ pid.rotate_left(17)
        ^ stack.rotate_left(31)
        ^ counter.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    for chunk in buf.chunks_mut(8) {
        let word = splitmix64(&mut state).to_le_bytes();
        let len = chunk.len();
        chunk.copy_from_slice(&word[..len]);
    }
}

/// splitmix64（`yeban-model` / `yeban-theory` 用的同一个混合器，见 ADR-0001 D5 的说明）。
#[cfg(test)]
fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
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
