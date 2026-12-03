//! **操作系统级建议锁**：`.yeban.lock` 的跨平台封装 [ARCH-SEC-001, MUST-GATE-008]。
//!
//! ## 规范原文与实现事实（先核验，后写码）
//!
//! `ARCH-SEC-001` 第 2 条的字面要求是 "Unix 调 `fcntl(fd, F_SETLK, &fl)`，
//! Windows 调 `LockFileEx`"。本机对 **stable Rust 1.99.0** 的 std 做了实测核验
//! （rustdoc 随工具链自带，见 `docs/ledger/lock-advisory-notes.md` §1），事实是：
//!
//! | 事实 | 出处 |
//! | :--- | :--- |
//! | `File::try_lock() -> Result<(), TryLockError>`、`File::try_lock_shared()` **1.89.0 稳定** | `rustdoc std::fs::struct.File` |
//! | `File::lock()` / `File::lock_shared()`（阻塞版）与 `File::unlock()` **同为 1.89.0 稳定** | 同上 |
//! | Unix 上它**就是** `flock(2)`（`LOCK_EX`/`LOCK_SH` + `LOCK_NB`），**不是** `fcntl(F_SETLK)` | rustdoc "Platform-specific behavior" |
//! | Windows 上它**就是** `LockFileEx`（`LOCKFILE_EXCLUSIVE_LOCK` + `LOCKFILE_FAIL_IMMEDIATELY`） | 同上 |
//! | `TryLockError::{WouldBlock, Error}` —— `WouldBlock` 明确表示"被别的句柄/进程持有" | rustdoc `std::fs::enum.TryLockError` |
//!
//! ⇒ **零新增依赖**：不需要 `libc`，也不需要 `windows-sys`。本 crate 的
//! `Cargo.toml` 只多了一行 `rust-version` 已经满足的事实（工具链 1.99.0 ≥ 1.89.0），
//! 没有动依赖图，因此 `docs/ledger/dependency-licenses.md` 不变。
//!
//! ### 为什么 `flock(2)` 比 `fcntl(F_SETLK)` 更符合本门禁的意图
//!
//! 两者都是建议锁，但在**崩溃自愈**这一点上语义不同（`MUST-GATE-008` 的
//! "崩溃留下永久锁"正是要修的病）：
//!
//! | | `fcntl(F_SETLK)` (POSIX record lock) | `flock(2)`（本实现） |
//! | :--- | :--- | :--- |
//! | 进程死亡（含 `SIGKILL`）时释放 | 是 | 是 |
//! | **关闭 fd** 时释放 | **否** —— 锁属于 (进程, inode)，`close` 不放 | 是（`LOCK_UN` / 最后一个 fd 关闭） |
//! | 进程内多个 fd 互相争用 | **否** —— 同进程对同一 inode 的 fcntl 锁互不冲突 | **是**（实测 S1） |
//!
//! 第二行是决定性的：`fcntl` 的"同进程 fd 之间不冲突"意味着**同一进程开两次**
//! 同一个工程拦不住（任务书场景 ①）；第三行则是 `MUST-GATE-008` 的
//! "并发读写立即抛出 `PROJECT_LOCKED`" 的前提。本实现的平台层因此是 `flock`，
//! `fcntl` 只作为**记录在案的偏差**（见 §"与规范的偏差"）。
//!
//! ## 三个场景的语义（判据见 `tests/lock_advisory.rs`）
//!
//! 1. **同一进程两个打开者**：`flock` 在 fd 粒度上判所有权，两个独立
//!    `File` 句柄（即两个 `Domain`）第二个必得 `WouldBlock` ⇒ `PROJECT_LOCKED`。
//!    *本线实测*：同一个进程内 `try_lock` 两个 fd，第二个 `Err(WouldBlock)`。
//! 2. **跨进程**：内核按 inode 仲裁，另一进程的另一 fd 同样 `WouldBlock`。
//!    *本线实测*：子进程（`std::process::Command` 跑同一个测试二进制 +
//!    隐藏参数）在父进程持锁时拿到 `WouldBlock`。
//! 3. **崩溃遗留陈旧锁**：进程死亡（含 `SIGKILL`）时内核**自动释放** `flock`，
//!    但锁文件**留在磁盘上**。 ⇒ **"文件存在"绝不是"被占用"的证据**，
//!    "能拿到建议锁"才是"没有活着的持有者"的证据。
//!    拿到锁之后立刻**原子地重写**锁内容（PID/时间戳/工程路径）。
//!    *本线实测*：`SIGKILL` 子进程后父进程 `try_lock` 立刻 `Ok`，
//!    且锁文件确实还在（这正是旧实现会永久锁死的那一步）。
//!
//! ## 原子创建与建议锁的先后（崩溃/竞态矩阵）
//!
//! 做法：**先 `create_new(true)` 原子创建**，**再**对 fd 加建议锁，**两者都成功**
//! 才算拿到锁。谁先谁后在崩溃点上的差别（这张表是设计的承重部分）：
//!
//! | 崩溃/竞态点 | 磁盘状态 | 下一个打开者看到什么 | 判定 |
//! | :--- | :--- | :--- | :--- |
//! | `create_new` 之前 | 无锁文件 | 自己创建 + 加锁 | 可打开 |
//! | `create_new` 成功，`try_lock` 之前 | **空锁文件**（0 字节） | 能拿到锁（无持有者） | 可打开并接管 — **正确** |
//! | `try_lock` 成功，写元数据之前 | 空锁文件 + 活锁 | `WouldBlock` | `PROJECT_LOCKED`（持有者活着） |
//! | 写元数据中（截断后 / 写完前） | **半截 JSON** | `WouldBlock` | `PROJECT_LOCKED`；元数据仅供人眼，**不参与判定** |
//! | 持有中崩溃（含 `SIGKILL`） | 完整元数据 + **无锁** | 能拿到锁 | 可打开并**接管重写** |
//! | 正常 `Drop`（排他） | 文件被删除 | 无锁文件 | 可打开 |
//!
//! 关键性质：**任何一行都不会永久锁死**。"空文件/半截 JSON/完整元数据但无人持有"
//! 三种残骸的处置完全相同 —— 拿得到建议锁就接管。旧实现（存在即拒）在三行的
//! 后两类上会永久拒绝打开，这就是 `MUST-GATE-008` 要修的病。
//!
//! 反过来，"存在即占用"被**显式否决**的判据是
//! `tests/lock_advisory.rs::a_lock_file_without_a_live_holder_is_not_occupied`
//! （造一份无人持有的锁文件 ⇒ 必须能打开；把实现改回"看一眼文件是否存在"它就变红）。
//!
//! ## 释放、inode 身份与"两个持有者"（T-FIX-470）
//!
//! 锁文件用 `unlink` 释放，这本身带一个**身份**竞态：A 打开旧 inode 并加锁成功，B 随即
//! `unlink`，C `create_new` 建出新 inode 并加锁成功 —— A 与 C 都拿到 `LockGuard`，
//! 锁的是**两个不同的文件**，互斥形同虚设。两条防线一起才成立：
//!
//! 1. **加锁后校验身份**（[`acquire`]）：锁住 fd 之后用
//!    [`path_is_same_file`] 比较 fd 与路径。不是同一个文件 ⇒ 我们锁的是已被 unlink
//!    的孤儿 ⇒ 释放、关句柄、重来（最多 [`LOCK_ACQUIRE_ATTEMPTS`] 次）。
//!    竞争者若在我们释放后拿到那把孤儿锁，它的身份校验同样会失败并重试。
//! 2. **持锁期间删除**（[`LockGuard::drop`]）：只有 `path_is_same_file` 为真才
//!    `remove_file`，而且**先删再释放建议锁**。先释放再删会把"释放之后抢到同一路径"
//!    的别人的锁文件删掉（那是同一类竞态的另一个方向）。
//!
//! 由此保持 `MUST-GATE-008` 的三条既有性质：残留锁文件仍可被接管（拿到建议锁即可）、
//! `WouldBlock` 仍带**加锁前**的持有者快照、正常关闭仍删掉锁文件（无残留）。
//!
//! ## 心跳与陈旧阈值（规范 §0.2 第 5 条的处理）
//!
//! 规范要求"每 3 秒刷新 `last_heartbeat`，超过 15 秒或 `kill(pid, 0)` 失败则允许接管"。
//! 本实现**按单调性收窄**了它，理由是一条硬性质：
//!
//! > 内核在进程死亡时释放 `flock` ⇒ **"建议锁被持有"是"持有者活着"的充分证据**；
//! > 反之不成立（持有者可能活着但心跳陈旧）。
//!
//! 因此本实现里**心跳不参与任何判定**，`last_heartbeat` 只是写给人看的诊断字段：
//!
//! - **锁被持有** ⇒ 一律 `PROJECT_LOCKED`，**无论**心跳多陈旧。
//!   （规范允许"心跳 > 15s ⇒ 接管"，但那需要 `kill(pid, 0)` 二次确认；
//!   心跳本身是可在崩溃前就已经陈旧的弱证据 —— 若只凭心跳接管，
//!   一个被 `SIGSTOP` 挂起或调度被饿死的活持有者会被强行抢锁。
//!   本线选择**不实现**基于心跳的抢占：宁可拒绝，也不误抢。
//!   这是**收窄**，不是遗漏，登记为 pending P2。）
//! - **锁没有被持有** ⇒ 一律可接管，**无论**锁文件里写着多新鲜的心跳。
//!   即 `STALE_HEARTBEAT_SECS` 描述的阈值在**当前实现里不是判据**。
//!
//! 为了让规范里的 15 秒仍然有一个可核对的出口，本模块提供
//! [`LockMetadata::heartbeat_age_secs`] 与常量 [`HEARTBEAT_INTERVAL_SECS`] /
//! [`STALE_HEARTBEAT_SECS`]：它们只在**诊断载荷**（`PROJECT_LOCKED` 的 `data`）里
//! 出现，供 UI 提示"持有者可能已卡死"，不改变判定。
//!
//! ## 与规范的偏差（登记，不隐藏）
//!
//! | 偏差 | 规范原文 | 本实现 | 理由 |
//! | :--- | :--- | :--- | :--- |
//! | 锁原语是 `flock(2)` 而不是 `fcntl(F_SETLK)` | §0.2 第 2 条 | `std::fs::File::try_lock` ⇒ `flock` | `fcntl` 同进程 fd 不互相冲突（实测），拦不住场景 ① |
//! | `F_GETLK` 风格的"查出被谁持有" | §0.2 第 2 条 | `flock` 无此查询；从**锁文件内容**读出持有者元数据 | 语义等价（谁持有 + 什么模式），且不需要 `unsafe`/`libc` |
//! | 心跳不参与判定 | §0.2 第 5 条（3s/15s/`kill(pid,0)`） | 见上（收窄） | 建议锁是单调的活体证据 |
//! | `--force-unlock` | §0.2 第 5 条 | 未实现（接管是**隐式**的：拿到锁即接管） | 接管不需要"强制"开关，残留锁自动可接管 |
//!
//! ## 平台矩阵：**持锁期间"谁能读锁文件"是两个平台最尖锐的差异**
//!
//! | 性质 | Unix（`flock(2)`） | Windows（`LockFileEx`） |
//! | :--- | :--- | :--- |
//! | 锁的强制性 | **建议锁**：不阻止其它句柄 `read`/`write` | **强制锁**：锁住的是**字节区间**，**其它句柄**（含同一进程的另一个句柄）对该区间的读写都被 OS 拒绝 |
//! | 持锁期间**从另一个句柄**读 `.yeban.lock` | 成功 | **失败**（`ERROR_LOCK_VIOLATION`，`os error 33`） |
//! | 持锁期间**通过持锁句柄**写元数据 | 成功 | 成功（锁的所有者可以读写自己的区间） |
//! | 持有者诊断信息的可靠来源 | 磁盘内容 **或** [`LockGuard::holder`] | **只能**是 [`LockGuard::holder`]（内存里那一份） |
//!
//! 这条差异是**实测**发现的（CI 的 `windows` 手动门禁第一次执行就红）：
//! `fs::read_to_string(guard.path())` 在持锁时读锁文件，Unix 通过、Windows 必然失败。
//! ⇒ 三条设计纪律（**不是**为了让 Windows 变绿，而是让两个平台的真实差异可见）：
//!
//! 1. **守卫自己携带它写入的元数据**：[`LockGuard::holder`] 恒可用，任何平台都不需要"持锁再读文件"；
//! 2. **"读持有者信息"发生在尝试加锁之前**：[`acquire`] 先用一个**独立的**读句柄取一份
//!    [`LockFileSnapshot`]，再 `try_lock`；`WouldBlock` 时把这份**加锁前**的快照交给调用方。
//!    （对**别人的**持有者，Windows 上这份快照同样是"读不到" —— 那是 OS 强制的，不是我们能绕的。）
//! 3. **必须容忍"元数据读不到"**：不 panic、不把打开操作判失败，而是在 `PROJECT_LOCKED`
//!    载荷里给出明确口径 `holderMetadata: "unavailable-on-this-platform"`。
//!    判据 `tests/lock_advisory.rs::holder_metadata_while_locked_is_platform_specific`
//!    按平台断言**两种**行为，**不删断言、不两边都跳过**。
//!
//! ## 平台矩阵
//!
//! | 平台 | 行为 |
//! | :--- | :--- |
//! | Unix（macOS/Linux，CI 的 x86_64 + aarch64） | `flock(2)` 真锁，**本机实测 + CI 编译** |
//! | Windows | `LockFileEx`（std 内部）；**CI 的 `windows` 手动门禁已真跑过一次并抓到本节的差异**（修复后由集成者复跑） |
//! | 其它（wasm 等） | **显式** [`LockError::UnsupportedPlatform`] ⇒ JSON-RPC 实现级 `-32005`；**绝不静默放过** |

use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;

/// 锁文件后缀（`demo.yeban` → `demo.yeban.lock`）。
pub const LOCK_SUFFIX: &str = ".lock";

/// 规范 §0.2 第 5 条的续约间隔（秒）。当前实现不发送心跳，常量在此把规范值钉住。
pub const HEARTBEAT_INTERVAL_SECS: u64 = 3;

/// 规范 §0.2 第 5 条的陈旧阈值（秒）。**当前实现里不是接管判据**（见模块头）。
pub const STALE_HEARTBEAT_SECS: u64 = 15;

/// 锁模式（`ARCH-SEC-001` 第 3 条的双模式）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockMode {
    /// `EXCLUSIVE_WRITE`：交互式主会话、破坏性编辑 CLI ⇒ 排他写锁。
    ExclusiveWrite,
    /// `SHARED_READ`：离线分析、批处理导出、多 Agent 并行只读审查 ⇒ 共享读锁。
    SharedRead,
}

impl LockMode {
    /// 写进锁元数据 `lock_mode` 字段的规范字符串。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ExclusiveWrite => "ExclusiveWrite",
            Self::SharedRead => "SharedRead",
        }
    }

    /// 排他模式。
    #[must_use]
    pub const fn is_exclusive(self) -> bool {
        matches!(self, Self::ExclusiveWrite)
    }
}

/// 工程文件的锁文件路径（`<工程文件名>.lock`，见 `docs/ledger/tools-domain-notes.md` needs-7）。
#[must_use]
pub fn lock_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().map_or_else(
        || std::ffi::OsString::from("project"),
        std::ffi::OsStr::to_os_string,
    );
    name.push(LOCK_SUFFIX);
    path.with_file_name(name)
}

/// 建议锁的失败分类。
///
/// 刻意**不**在这里直接产出契约错误码：本模块只管"OS 层面发生了什么"，
/// 到 `PROJECT_LOCKED` 的映射是 [`crate::domain::store`] 的唯一职责
/// （`ADR-0001 D25` 的 20 值联集）。
#[derive(Debug)]
pub enum LockError {
    /// 锁已被**别的活着的持有者**占用（内核仲裁，含跨进程与同进程另一个 fd）。
    ///
    /// 携带**尝试加锁之前**读到的锁文件快照：Windows 的 `LockFileEx` 是强制锁，
    /// 一旦有人持有，我们连读都读不到 —— 那份"读不到"本身就是必须如实上报的事实。
    WouldBlock {
        /// 加锁前读到的锁文件快照（可能是"读不到"）。
        snapshot: LockFileSnapshot,
    },
    /// 本平台没有实现建议锁 ⇒ 显式失败，**绝不静默放过**。
    UnsupportedPlatform {
        /// `std::env::consts::OS`。
        os: &'static str,
        /// 规范 ID，便于在 JSON-RPC `data` 里定位。
        spec_id: &'static str,
    },
    /// 真实的 I/O 失败（权限、磁盘、坏 fd……）。
    Io(std::io::Error),
}

impl std::fmt::Display for LockError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::WouldBlock { .. } => write!(f, "文件建议锁已被其它持有者占用"),
            Self::UnsupportedPlatform { os, spec_id } => write!(
                f,
                "平台 `{os}` 没有实现 OS 建议锁 ({spec_id})；为避免静默放任并发写, 拒绝打开"
            ),
            Self::Io(error) => write!(f, "文件建议锁系统调用失败: {error}"),
        }
    }
}

impl std::error::Error for LockError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::WouldBlock { .. } | Self::UnsupportedPlatform { .. } => None,
        }
    }
}

/// 锁文件在**某一次尝试加锁之前**的可读快照（`ARCH-SEC-001` 第 4 条）。
///
/// 存在的理由是一条平台事实：Windows 的 `LockFileEx` 锁的是**字节区间**且是**强制**的，
/// 因此"持有者活着的时候去读锁文件"在 Windows 上**必然失败**（含同进程的另一个句柄）。
/// 把"读到什么/读不到"显式建模成一个值，才能让诊断载荷如实区分
/// **"锁文件里写着别人"** 与 **"这个平台不允许我们看"** —— 而不是把两者都糊成 `None`。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LockFileSnapshot {
    /// 锁文件原文；`None` = 读不到（Windows 强制锁 / 权限 / 文件刚被删）。
    raw: Option<String>,
}

impl LockFileSnapshot {
    /// 读一份快照。**调用点必须在任何加锁尝试之前**（否则 Windows 上读到的永远是"失败"）。
    #[must_use]
    pub fn read(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(raw) => Self { raw: Some(raw) },
            Err(_) => Self { raw: None },
        }
    }

    /// 读不到（不碰文件系统）。
    #[must_use]
    pub const fn unreadable() -> Self {
        Self { raw: None }
    }

    /// 是否读到了内容（**不是**"内容是否合法 JSON"）。
    #[must_use]
    pub const fn readable(&self) -> bool {
        self.raw.is_some()
    }

    /// 原文（读不到时为 `None`）。
    #[must_use]
    pub fn raw(&self) -> Option<&str> {
        self.raw.as_deref()
    }

    /// 解析出的持有者元数据（坏 JSON / 读不到 ⇒ `None`；**元数据不参与占用判定**）。
    #[must_use]
    pub fn metadata(&self) -> Option<LockMetadata> {
        self.raw.as_deref().and_then(LockMetadata::parse)
    }

    /// 进诊断载荷 `holderMetadata` 的口径字符串。
    ///
    /// `"unavailable-on-this-platform"` 是**平台事实**（Windows 强制锁），
    /// `"unavailable"` 是其它原因的读失败（权限、文件已删）。
    #[must_use]
    pub const fn availability(&self) -> &'static str {
        if self.raw.is_some() {
            "available"
        } else if cfg!(windows) {
            "unavailable-on-this-platform"
        } else {
            "unavailable"
        }
    }

    /// 给人看的持有者文本（读不到时给出**原因**，而不是一个空串）。
    #[must_use]
    pub fn holder_text(&self) -> String {
        self.raw
            .clone()
            .unwrap_or_else(|| format!("<{}>", self.availability()))
    }
}

/// 锁文件里那份**给人看的**元数据协议（`ARCH-SEC-001` 第 4 条）。
///
/// 它**不参与任何判定**（判定只看建议锁），只用于 `PROJECT_LOCKED` 的
/// 诊断载荷与 `--force-unlock` 式的人眼排查。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockMetadata {
    /// 持有者 PID。
    pub pid: u32,
    /// 持有者主机名。
    pub hostname: String,
    /// 持有者应用版本。
    pub app_version: String,
    /// `ExclusiveWrite` / `SharedRead`。
    pub lock_mode: String,
    /// 加锁时刻（Unix 秒）。
    pub started_at: u64,
    /// 最近心跳（Unix 秒）。当前实现只在获取锁时写一次。
    pub last_heartbeat: u64,
    /// 被锁的工程文件路径（规范 §0.2 示例里没有，但它是接管审计的关键字段）。
    pub project_path: String,
}

impl LockMetadata {
    /// 为一次成功的加锁构造元数据。
    #[must_use]
    pub fn new(project_path: &Path, mode: LockMode) -> Self {
        let now = unix_secs_now();
        Self {
            pid: std::process::id(),
            hostname: hostname(),
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            lock_mode: mode.as_str().to_owned(),
            started_at: now,
            last_heartbeat: now,
            project_path: project_path.display().to_string(),
        }
    }

    /// 解析锁文件内容。坏 JSON / 半截文件 ⇒ `None`（**不是**错误：
    /// 元数据只是给人看的，损坏的元数据不改变"锁是否被持有"的判定）。
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(text).ok()?;
        Some(Self {
            pid: u32::try_from(value.get("pid")?.as_u64()?).ok()?,
            hostname: value
                .get("hostname")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_owned(),
            app_version: value
                .get("app_version")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_owned(),
            lock_mode: value
                .get("lock_mode")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_owned(),
            started_at: value.get("started_at").and_then(Value::as_u64).unwrap_or(0),
            last_heartbeat: value
                .get("last_heartbeat")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            project_path: value
                .get("project_path")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
        })
    }

    /// 心跳距当前时刻的秒数（`0` 表示"就在刚刚"；时钟回拨按 `0` 处理）。
    ///
    /// 只用于诊断载荷 —— **当前实现不用它做接管判定**（见模块头）。
    #[must_use]
    pub fn heartbeat_age_secs(&self) -> u64 {
        unix_secs_now().saturating_sub(self.last_heartbeat)
    }

    /// 序列化成落盘文本（美化 JSON + 结尾换行）。
    #[must_use]
    pub fn to_json(&self) -> String {
        let mut json = serde_json::to_string_pretty(&serde_json::json!({
            "pid": self.pid,
            "hostname": self.hostname,
            "app_version": self.app_version,
            "lock_mode": self.lock_mode,
            "started_at": self.started_at,
            "last_heartbeat": self.last_heartbeat,
            "project_path": self.project_path,
        }))
        .unwrap_or_else(|_| String::from("{}"));
        json.push('\n');
        json
    }
}

/// 主机名（读不到就用 `unknown` —— 锁元数据不是承重信息）。
#[must_use]
pub fn hostname() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| String::from("unknown"))
}

/// 当前 Unix 秒。
fn unix_secs_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |delta| delta.as_secs())
}

// ---------------------------------------------------------------------------
// 平台层：std 的 `File::try_lock*`（Unix = flock(2)，Windows = LockFileEx）
// ---------------------------------------------------------------------------

/// Unix（macOS / Linux）：`std::fs::File::try_lock` 就是 `flock(2)`。
#[cfg(unix)]
mod platform {
    use super::LockError;

    /// 尝试取排他建议锁（非阻塞）。
    pub(super) fn try_lock_exclusive(file: &std::fs::File) -> Result<(), LockError> {
        file.try_lock().map_err(convert)
    }

    /// 尝试取共享建议锁（非阻塞）。
    pub(super) fn try_lock_shared(file: &std::fs::File) -> Result<(), LockError> {
        file.try_lock_shared().map_err(convert)
    }

    /// 释放本 fd 上的建议锁。
    pub(super) fn release(file: &std::fs::File) -> Result<(), LockError> {
        file.unlock().map_err(LockError::Io)
    }

    /// Unix 没有 Windows 的 delete-pending 窗口。
    pub(super) fn lock_file_is_delete_pending(_path: &std::path::Path) -> bool {
        false
    }

    fn convert(error: std::fs::TryLockError) -> LockError {
        match error {
            // 快照由 `acquire` 在调用点填上（它才是"加锁前读到的那一份"的持有者）。
            std::fs::TryLockError::WouldBlock => LockError::WouldBlock {
                snapshot: super::LockFileSnapshot::unreadable(),
            },
            std::fs::TryLockError::Error(error) => LockError::Io(error),
        }
    }
}

/// Windows：std 内部走 `LockFileEx`。
///
/// **本机（macOS）从未编译过这个分支** —— 它登记为 pending P1，
/// 由 CI 的 `windows-latest`（若启用）或人工核验后才算"验过"。
/// 注意 std 的告警：**只以 append 方式打开的文件锁不住**，
/// 因此 [`LockGuard::open_lock_file`] 一律用 `read(true).write(true)` 打开。
#[cfg(windows)]
mod platform {
    use super::LockError;

    /// 真正的 Windows delete-pending 探测：打开属性句柄并读 `FILE_STANDARD_INFO`。
    #[allow(unsafe_code)]
    pub(super) fn lock_file_is_delete_pending(path: &std::path::Path) -> bool {
        use std::mem::size_of;
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::Storage::FileSystem::{
            CreateFileW, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE, FILE_STANDARD_INFO, FileStandardInfo, GetFileInformationByHandleEx,
            OPEN_EXISTING,
        };

        if path_is_absent_from_parent_directory(path) {
            return true;
        }
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut info = FILE_STANDARD_INFO::default();
        // SAFETY: `wide` 以 NUL 结尾；`info` 是栈上可写；句柄返回前关闭。
        unsafe {
            let handle = CreateFileW(
                wide.as_ptr(),
                FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            );
            if handle == INVALID_HANDLE_VALUE {
                return false;
            }
            let ok = GetFileInformationByHandleEx(
                handle,
                FileStandardInfo,
                std::ptr::from_mut(&mut info).cast(),
                size_of::<FILE_STANDARD_INFO>() as u32,
            );
            let _ = CloseHandle(handle);
            ok != 0 && info.DeletePending
        }
    }

    fn path_is_absent_from_parent_directory(path: &std::path::Path) -> bool {
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
            return false;
        };
        match std::fs::read_dir(parent) {
            Ok(entries) => !entries
                .filter_map(Result::ok)
                .any(|entry| entry.file_name().as_os_str() == name),
            Err(_) => false,
        }
    }

    /// 尝试取排他建议锁（非阻塞）。
    pub(super) fn try_lock_exclusive(file: &std::fs::File) -> Result<(), LockError> {
        file.try_lock().map_err(convert)
    }

    /// 尝试取共享建议锁（非阻塞）。
    pub(super) fn try_lock_shared(file: &std::fs::File) -> Result<(), LockError> {
        file.try_lock_shared().map_err(convert)
    }

    /// 释放本句柄上的建议锁。
    pub(super) fn release(file: &std::fs::File) -> Result<(), LockError> {
        file.unlock().map_err(LockError::Io)
    }

    fn convert(error: std::fs::TryLockError) -> LockError {
        match error {
            // 快照由 `acquire` 在调用点填上（它才是"加锁前读到的那一份"的持有者）。
            std::fs::TryLockError::WouldBlock => LockError::WouldBlock {
                snapshot: super::LockFileSnapshot::unreadable(),
            },
            std::fs::TryLockError::Error(error) => LockError::Io(error),
        }
    }
}

/// 其它平台（wasm 等）：**显式**不支持，绝不静默放过并发写。
#[cfg(not(any(unix, windows)))]
mod platform {
    use super::LockError;

    /// 规范 ID（`ARCH-SEC-001`）+ `MUST-GATE-008`。
    const SPEC_ID: &str = "ARCH-SEC-001/MUST-GATE-008";

    fn unsupported() -> LockError {
        LockError::UnsupportedPlatform {
            os: std::env::consts::OS,
            spec_id: SPEC_ID,
        }
    }

    pub(super) fn try_lock_exclusive(_file: &std::fs::File) -> Result<(), LockError> {
        Err(unsupported())
    }

    pub(super) fn try_lock_shared(_file: &std::fs::File) -> Result<(), LockError> {
        Err(unsupported())
    }

    pub(super) fn release(_file: &std::fs::File) -> Result<(), LockError> {
        Err(unsupported())
    }

    /// 其它平台没有 Windows 的 delete-pending 窗口。
    pub(super) fn lock_file_is_delete_pending(_path: &std::path::Path) -> bool {
        false
    }
}

// ---------------------------------------------------------------------------
// 守卫
// ---------------------------------------------------------------------------

/// 持有中的 `.yeban.lock`（**原子创建 + OS 建议锁**，`Drop` 释放）。
///
/// RAII 语义：`file` 字段的存在就是"建议锁活着"的物理证据 ——
/// `flock` 在最后一个指向该 inode 的 fd 关闭时（含进程死亡）释放。
/// 因此**销毁守卫 = 释放锁**，连 `Drop` 都不需要显式 `unlock`
/// （本实现仍然显式 `unlock`，让"释放"在代码里可见，而不是一个隐式副作用）。
///
/// **刻意不实现 `Clone`**：克隆守卫等于克隆一个"谁先 `Drop` 谁删锁文件"的
/// 双重所有权。`Domain` 因此也不实现 `Clone`。
#[derive(Debug)]
pub struct LockGuard {
    /// 加锁的目标（工程文件路径，不是锁文件路径）。
    project_path: PathBuf,
    /// 锁文件路径。
    path: PathBuf,
    /// 锁模式。
    mode: LockMode,
    /// **持有建议锁的句柄**。字段顺序保证它在 `Drop` 之前一直活着。
    ///
    /// `Option` 只为 `Drop` 能 `take` 出来释放；正常情况下永远是 `Some`。
    file: Option<File>,
    /// 本次加锁是否是"接管崩溃遗留"。
    took_over_stale_lock: bool,
    /// **守卫自己携带的**持有者元数据（不读磁盘）。
    ///
    /// - 排他：就是本进程刚写进锁文件的那一份 ⇒ 恒为 `Some`；
    /// - 共享：加锁前从锁文件读到的上一份（读者**不写**元数据）⇒ 可能为 `None`。
    ///
    /// 这个字段是 Windows 兼容性的落点：`LockFileEx` 是强制锁，持锁期间
    /// **任何其它句柄**（含自己开的第二个句柄）都读不到锁文件内容，因此
    /// "持有者是谁"只能由守卫自己回答。
    holder: Option<LockMetadata>,
    /// 加锁**之前**读到的锁文件快照（诊断用；可读性随平台而变）。
    holder_snapshot: LockFileSnapshot,
}

impl LockGuard {
    /// 锁文件路径。
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 被锁的工程文件路径。
    #[must_use]
    pub fn project_path(&self) -> &Path {
        &self.project_path
    }

    /// 锁模式。
    #[must_use]
    pub const fn mode(&self) -> LockMode {
        self.mode
    }

    /// 本次加锁是否接管了一份**崩溃遗留的陈旧锁文件**。
    ///
    /// 语义：锁文件本来就在，但**没有任何活着的持有者**（内核里没有对应的
    /// 建议锁），因此本进程拿到了建议锁并重写了它的内容。
    #[must_use]
    pub const fn took_over_stale_lock(&self) -> bool {
        self.took_over_stale_lock
    }

    /// **持有者元数据**（`ARCH-SEC-001` 第 4 条）。
    ///
    /// 这是诊断路径的**唯一**可靠来源：它住在内存里，因此
    /// Unix（建议锁）与 Windows（强制锁）**行为一致** —— 不要"持锁后再去读锁文件"，
    /// 那在 Windows 上必然失败（见模块头的平台矩阵）。
    #[must_use]
    pub const fn holder(&self) -> Option<&LockMetadata> {
        self.holder.as_ref()
    }

    /// 加锁**之前**读到的锁文件快照（可读性随平台而变）。
    #[must_use]
    pub const fn holder_snapshot(&self) -> &LockFileSnapshot {
        &self.holder_snapshot
    }

    /// 持有中的建议锁句柄（只读；用于让"锁一直活着"有可观察出口）。
    #[must_use]
    pub fn file(&self) -> Option<&File> {
        self.file.as_ref()
    }

    /// 锁文件的**磁盘内容**（诊断用，best-effort）。
    ///
    /// ⚠ **平台差异**：Windows 的 `LockFileEx` 是强制锁，**自己持锁期间**用另一个句柄读
    /// 会被 OS 拒绝 ⇒ 这里返回 `"<unreadable>"`。**不要**用它断言持有者是谁，
    /// 那要用 [`LockGuard::holder`]（内存里那一份，两个平台一致）。
    #[must_use]
    pub fn lock_file_contents(&self) -> String {
        std::fs::read_to_string(&self.path).unwrap_or_else(|_| String::from("<unreadable>"))
    }
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        // 只有**排他**持有者删除锁文件。
        //
        // 共享读者**不删**：删文件不能唤醒已经在等别的 inode 的竞争者
        // （典型 check-then-lock 竞态），反而制造"看起来释放了其实没有"的假象。
        // 读者留下的锁文件是**可接管**的（下一次拿排他锁即可接管并重写），
        // 所以它不会变成永久锁 —— 这正是 `MUST-GATE-008` 要的性质。
        //
        // ⭐ T-FIX-470：删之前必须确认**路径仍指向我们锁住的这个文件**，而且要在
        // **释放建议锁之前**删。
        //
        // - 先校验：若路径已被换掉（别人删了旧文件、建了新文件），删的就是**别人的
        //   锁文件** —— 那会让对方在不知情的情况下失去互斥。
        // - 先删再释放：释放之后、删之前若有人抢到同一路径的锁，我们照样会把他的
        //   文件删掉（同一类竞态）。持锁期间删则不会 —— 竞争者要么在 `try_lock`
        //   上被拒，要么拿到的是**已被我们 unlink** 的孤儿 inode，其 `acquire`
        //   的身份校验会发现路径不再指向它，放手重来。
        if self.mode.is_exclusive() {
            let ours = self
                .file
                .as_ref()
                .is_some_and(|file| path_is_same_file(&self.path, file).unwrap_or(false));
            if ours {
                let _ = std::fs::remove_file(&self.path);
            }
        }
        // 释放失败不做任何事: `Drop` 里 panic 会让"关闭工程"变成崩溃。
        // ⚠ 顺序：**先删（持锁）再放锁**。反过来的话，释放之后抢到同一路径的
        // 竞争者会被我们删掉它的锁文件（见上面那段的推理）。
        if let Some(file) = self.file.take() {
            let _ = platform::release(&file);
            drop(file);
        }
    }
}

// ---------------------------------------------------------------------------
// 加锁
// ---------------------------------------------------------------------------

/// **原子创建 + OS 建议锁**。
///
/// 语义（`MUST-GATE-008`）：
///
/// 1. `OpenOptions::new().write(true).create_new(true)` **原子创建**锁文件
///    （`O_CREAT | O_EXCL`）；已存在则退化为普通打开（不是错误 —— 见下一步）。
/// 2. 对 fd 施加建议锁：排他模式 `try_lock()`，共享模式 `try_lock_shared()`。
/// 3. **两者都成功**才返回 `Ok(guard)`。
///
/// `took_over_stale_lock` 的判定：锁文件**本来就在**（`create_new` 报 `AlreadyExists`）
/// 而本次仍然拿到了排他建议锁 ⇒ 原持有者已经死了（内核释放了 `flock`），
/// 本进程接管并原子重写锁内容。
///
/// # Errors
///
/// - 锁被别的活着的持有者占用 → [`LockError::WouldBlock`]（调用方映射成 `PROJECT_LOCKED`；
///   载荷里带着**加锁前**读到的锁文件快照）；
/// - 平台无建议锁 → [`LockError::UnsupportedPlatform`]；
/// - 文件系统失败 → [`LockError::Io`]。
pub fn acquire(project_path: &Path, mode: LockMode) -> Result<LockGuard, LockError> {
    let lock_file = lock_path(project_path);
    // ⭐ T-FIX-470：打开 + 加锁 + **身份校验** 是一个有界重试的整体。
    //
    // 只做「打开 + 加锁」是不够的：锁文件用 `unlink` 释放 ⇒ 路径可能在我们
    // 拿到 fd 之后指向**另一个 inode**（释放者删掉旧文件、别人 `create_new` 建了
    // 新文件）。这时我们锁住的只是**已经从命名空间消失**的那个 inode，而另一个
    // 写者锁住了路径上的新文件 —— 两个"持有者"各持一把，互斥失效。
    //
    // 所以：加锁成功后必须确认「fd 与路径仍是同一个文件」。不是 ⇒ 放手（释放
    // 建议锁、关句柄）并重来，本次的锁不算数。
    for _ in 0..LOCK_ACQUIRE_ATTEMPTS {
        if let Some(guard) = try_acquire_once(project_path, &lock_file, mode)? {
            return Ok(guard);
        }
    }
    Err(LockError::Io(std::io::Error::other(format!(
        "锁文件标识在 {LOCK_ACQUIRE_ATTEMPTS} 次尝试内反复变化，拒绝持有一把无法证明属于该路径的锁: {}",
        lock_file.display()
    ))))
}

/// 一次「打开 → 加锁 → 身份校验」。身份不符（路径已指向别的文件）⇒ `Ok(None)`，
/// 调用方重试；被活着的持有者占用 ⇒ `Err(WouldBlock)`（不重试：那是真实占用）。
fn try_acquire_once(
    project_path: &Path,
    lock_file: &Path,
    mode: LockMode,
) -> Result<Option<LockGuard>, LockError> {
    let (file, created) = open_lock_file(lock_file)?;
    // 判据缝（T-FIX-470）：模拟"另一个持有者在 open 与 lock 之间正常释放（含 unlink）"。
    #[cfg(test)]
    {
        let hook = BETWEEN_OPEN_AND_LOCK.with(|slot| slot.borrow_mut().take());
        if let Some(hook) = hook {
            hook();
        }
    }
    // **加锁之前**读一份持有者快照：Windows 的 `LockFileEx` 是强制锁，一旦我们自己
    // 或别人持锁，之后任何其它句柄的读取都会被 OS 拒绝 —— 因此这一次读取的机会
    // 只在"还没锁上"的窗口里（见模块头的平台矩阵）。
    let holder_snapshot = LockFileSnapshot::read(lock_file);
    // `created == false` ⇒ 文件本来就在。此刻"是否陈旧"还没有结论 ——
    // 它取决于下一行能不能拿到建议锁。
    let took_over_stale_lock = !created && mode.is_exclusive();

    let locked = if mode.is_exclusive() {
        platform::try_lock_exclusive(&file)
    } else {
        platform::try_lock_shared(&file)
    };
    // 刻意展开成 `if let Err(...) { return Err(...) }` 而不是 `locked?`：
    // 这里有一个**必须写下来**的负向决定 —— 加锁失败时**不删锁文件**
    // （`WouldBlock` 说明别人正持有它，`Io` 说明我们连自己的创建都没落成；
    //  两种情况都不该由失败者去动那个文件。一个 0 字节的残留锁文件是无害的：
    //  它没有任何持有者，下一次打开会拿到建议锁并接管重写）。
    // 另一处细节：`WouldBlock` 必须**带走加锁前那份快照**，否则调用方会想去
    // "现在读一次" —— 那在 Windows 上必然失败，等于把诊断信息丢掉。
    if let Err(error) = locked {
        return Err(match error {
            LockError::WouldBlock { .. } => LockError::WouldBlock {
                snapshot: holder_snapshot,
            },
            other => other,
        });
    }

    // ⭐ 身份校验（T-FIX-470）：锁住的 fd 必须仍是**路径此刻指向的那个文件**。
    // 不是 ⇒ 我们锁的是别人已经 unlink 掉的 inode（孤儿），立刻放手并让调用方重试。
    match path_is_same_file(lock_file, &file) {
        Ok(true) => {}
        Ok(false) => {
            // 放手：释放建议锁 + 关句柄。⛔ 不删路径 —— 那个文件不是我们的。
            let _ = platform::release(&file);
            drop(file);
            return Ok(None);
        }
        Err(error) => {
            let _ = platform::release(&file);
            return Err(LockError::Io(error));
        }
    }

    // 共享读者**不写**元数据（不截断别人正在写的），因此它携带的是"加锁前读到的那一份"。
    let mut guard = LockGuard {
        project_path: project_path.to_path_buf(),
        path: lock_file.to_path_buf(),
        mode,
        file: Some(file),
        took_over_stale_lock,
        holder: if mode.is_exclusive() {
            None
        } else {
            holder_snapshot.metadata()
        },
        holder_snapshot,
    };

    // 排他模式才重写内容：共享读者不能截断别人正在写的元数据。
    if mode.is_exclusive() {
        let metadata = LockMetadata::new(project_path, mode);
        if let Err(error) = rewrite_metadata(guard.file.as_ref(), &metadata) {
            // 元数据写失败 ⇒ 撤掉这次加锁（不能留下"锁是我的但内容是别人的/半截的"）。
            // 删文件前同样做身份校验：删的必须是**我们锁住的**那个文件。
            let ours = guard
                .file
                .as_ref()
                .is_some_and(|file| path_is_same_file(&guard.path, file).unwrap_or(false));
            if ours {
                let _ = std::fs::remove_file(&guard.path);
            }
            guard.file = None;
            return Err(LockError::Io(error));
        }
        // **先把元数据放进守卫再返回**：这是"持锁期间谁持有"的唯一可靠来源。
        guard.holder = Some(metadata);
    }
    Ok(Some(guard))
}

/// `acquire` 的**整体**尝试次数上限（打开 + 加锁 + 身份校验算一次）。
///
/// 身份校验失败意味着"路径上的锁文件在我们打开之后被换掉了"，这是竞争而不是故障：
/// 重试一次通常就落到新文件上。8 次仍反复变化 ⇒ 放弃并响亮报错（⛔ 不返回一把
/// 无法证明属于该路径的锁）。
const LOCK_ACQUIRE_ATTEMPTS: usize = 8;

// 判据缝（T-FIX-470）：在 `open` 之后、`try_lock` 之前执行一次注入动作，
// 用来**确定性地**复现"另一持有者恰好在这两步之间释放（含 unlink）"。
// 只在 `#[cfg(test)]` 存在，生产构建里没有这个静态量。
#[cfg(test)]
thread_local! {
    static BETWEEN_OPEN_AND_LOCK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

/// 单次打开最多尝试 `create_new` 的次数。
///
/// 只为覆盖“`AlreadyExists` 之后、普通 `open` 之前文件被释放者删掉”的窗口；
/// 不用于吞掉真实 IO 故障（父目录不在等仍在第一次就返回）。
const LOCK_OPEN_ATTEMPTS: usize = 8;

/// Windows delete-pending 重试之间的退避。
const LOCK_OPEN_DELETE_PENDING_RETRY_DELAY: Duration = Duration::from_millis(5);

/// 判据缝：下一次 `create_new` 报 `AlreadyExists` 后删掉锁文件，模拟并发释放。
/// 只在 `#[cfg(test)]` 存在，生产构建里没有这个静态量。
#[cfg(test)]
static DELETE_LOCK_FILE_AFTER_ALREADY_EXISTS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
thread_local! {
    static FORCE_LOCK_FILE_PERMISSION_DENIED: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
    static FORCE_LOCK_FILE_PERMISSION_DENIED_ALWAYS: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
    static FORCE_LOCK_FILE_DELETE_PENDING: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

#[cfg(test)]
fn forced_lock_file_permission_denied() -> bool {
    if FORCE_LOCK_FILE_PERMISSION_DENIED_ALWAYS.with(std::cell::Cell::get) {
        return true;
    }
    FORCE_LOCK_FILE_PERMISSION_DENIED.with(|flag| flag.replace(false))
}

fn lock_file_is_delete_pending(path: &Path) -> bool {
    #[cfg(test)]
    if FORCE_LOCK_FILE_DELETE_PENDING.with(std::cell::Cell::get) {
        return true;
    }
    platform::lock_file_is_delete_pending(path)
}

/// 打开（必要时原子创建）锁文件。返回 `(file, 是否由本次创建)`。
///
/// `create_new` 报 `AlreadyExists` 后要再 `open` 同一个路径；这两步之间，正在释放的
/// 排他持有者（[`LockGuard::drop`]）可能 `remove_file`，于是普通 `open` 拿到
/// `NotFound`。那不是“文件系统坏了”，而是**这次竞争输了**：文件已被释放者删掉，
/// 回到 `create_new` 重试即可由本次原子创建。最多重试 [`LOCK_OPEN_ATTEMPTS`] 次。
fn open_lock_file(lock_file: &Path) -> Result<(File, bool), LockError> {
    let mut last_not_found = None;
    let mut last_retryable = None;
    for _ in 0..LOCK_OPEN_ATTEMPTS {
        #[cfg(test)]
        if forced_lock_file_permission_denied() {
            let error = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
            if lock_file_is_delete_pending(lock_file) {
                last_retryable = Some(error);
                std::thread::sleep(LOCK_OPEN_DELETE_PENDING_RETRY_DELAY);
                continue;
            }
            return Err(LockError::Io(error));
        }
        match OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(lock_file)
        {
            Ok(file) => return Ok((file, true)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                #[cfg(test)]
                if DELETE_LOCK_FILE_AFTER_ALREADY_EXISTS
                    .swap(false, std::sync::atomic::Ordering::SeqCst)
                {
                    let _ = std::fs::remove_file(lock_file);
                }
                match OpenOptions::new().read(true).write(true).open(lock_file) {
                    Ok(file) => return Ok((file, false)),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        last_not_found = Some(error);
                    }
                    Err(error)
                        if error.kind() == std::io::ErrorKind::PermissionDenied
                            && lock_file_is_delete_pending(lock_file) =>
                    {
                        last_retryable = Some(error);
                        std::thread::sleep(LOCK_OPEN_DELETE_PENDING_RETRY_DELAY);
                    }
                    Err(error) => return Err(LockError::Io(error)),
                }
            }
            Err(error)
                if error.kind() == std::io::ErrorKind::PermissionDenied
                    && lock_file_is_delete_pending(lock_file) =>
            {
                last_retryable = Some(error);
                std::thread::sleep(LOCK_OPEN_DELETE_PENDING_RETRY_DELAY);
            }
            Err(error) => return Err(LockError::Io(error)),
        }
    }
    Err(LockError::Io(
        last_retryable.or(last_not_found).unwrap_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "锁文件在 create_new/open 竞态里反复消失（重试上限已到）",
            )
        }),
    ))
}

/// **原子地**把锁内容重写成给定元数据（`ftruncate` + `write` + `fsync`）。
fn rewrite_metadata(file: Option<&File>, metadata: &LockMetadata) -> std::io::Result<()> {
    let Some(file) = file else {
        return Err(std::io::Error::other("锁句柄已经不在守卫里"));
    };
    file.set_len(0)?;
    (&*file).write_all(metadata.to_json().as_bytes())?;
    file.sync_all()
}

/// 判断 `path` 此刻是否仍指向 `file` 打开的那个文件（设备 + inode / 文件索引）。
///
/// 为什么需要它（T-FIX-470）：锁文件用 `unlink` 释放，所以"我拿到了 fd"不等于
/// "我锁住的就是这个路径"。只有两者是同一个文件时，持有建议锁才等于持有该路径的锁。
///
/// 路径已不存在（被释放者删掉）⇒ `Ok(false)`（不是错误：那是竞争输了）。
fn path_is_same_file(path: &Path, file: &File) -> std::io::Result<bool> {
    let held = same_file::Handle::from_file(file.try_clone()?)?;
    match same_file::Handle::from_path(path) {
        Ok(probe) => Ok(held == probe),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// 读锁文件里的持有者元数据（诊断用）。返回 `(原文, 解析结果)`。
///
/// ⚠ **平台差异**：Windows 上若锁正被持有，这次读取会被 OS 拒绝 ⇒ 返回
/// `("<unavailable-on-this-platform>", None)`。**不 panic、不报错** ——
/// "读不到"是一个必须如实上报的事实，而不是一个失败。
#[must_use]
pub fn read_metadata(project_path: &Path) -> (String, Option<LockMetadata>) {
    let snapshot = read_snapshot(project_path);
    (snapshot.holder_text(), snapshot.metadata())
}

/// 读一份锁文件快照（诊断用；**不 panic**）。
#[must_use]
pub fn read_snapshot(project_path: &Path) -> LockFileSnapshot {
    LockFileSnapshot::read(&lock_path(project_path))
}

#[cfg(test)]
mod lock_open_race_tests {
    use super::*;
    use std::sync::atomic::Ordering;

    /// `create_new` 的 `AlreadyExists` 与随后 `open` 之间，排他持有者可能刚删掉
    /// 锁文件（`LockGuard::drop`）。`open` 的 `NotFound` 不得原样冒给保存侧：
    /// 回到 `create_new` 重试，本次应当原子创建成功（`created == true`）。
    #[test]
    fn a_lock_file_removed_between_create_new_and_open_is_recreated() {
        let dir = std::env::temp_dir().join(format!(
            "yeban-lock-open-race-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).expect("临时目录");
        let path = dir.join("race.yeban.lock");
        std::fs::write(&path, b"stale-holder").expect("预置锁文件");

        DELETE_LOCK_FILE_AFTER_ALREADY_EXISTS.store(true, Ordering::SeqCst);
        let (file, created) = open_lock_file(&path).expect("竞态不得变成 NotFound");
        assert!(
            created,
            "文件在 open 前被删 ⇒ 重试的 create_new 应由本次创建"
        );
        assert!(path.exists(), "重试成功后锁文件必须在盘上");
        drop(file);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 判据缝下的 delete-pending `PermissionDenied`：必须重试并原子创建成功。
    #[test]
    fn a_delete_pending_permission_denied_is_retried() {
        let dir = scratch("delete-pending-sim");
        let path = dir.join("race.yeban.lock");

        FORCE_LOCK_FILE_DELETE_PENDING.with(|flag| flag.set(true));
        FORCE_LOCK_FILE_PERMISSION_DENIED.with(|flag| flag.set(true));
        let (file, created) =
            open_lock_file(&path).expect("delete-pending 的 PermissionDenied 必须重试");
        assert!(created, "重试后的 create_new 应由本次创建");
        assert!(path.is_file(), "重试成功后锁文件必须在盘上");

        drop(file);
        FORCE_LOCK_FILE_DELETE_PENDING.with(|flag| flag.set(false));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 对照判据：没有 delete-pending 证据的 PermissionDenied 必须第一次就返回。
    #[test]
    fn a_permission_denied_without_delete_pending_is_not_retried() {
        let dir = scratch("permission-denied-control");
        let path = dir.join("race.yeban.lock");
        std::fs::write(&path, b"control-holder").expect("对照文件必须在盘上");

        FORCE_LOCK_FILE_DELETE_PENDING.with(|flag| flag.set(false));
        FORCE_LOCK_FILE_PERMISSION_DENIED.with(|flag| flag.set(true));
        let error = open_lock_file(&path).expect_err("无 delete-pending 证据不得重试");
        match error {
            LockError::Io(error) => assert_eq!(
                error.kind(),
                std::io::ErrorKind::PermissionDenied,
                "错误种类必须原样保留"
            ),
            other => panic!("期望 LockError::Io(PermissionDenied)，实得 {other:?}"),
        }
        assert!(path.exists(), "对照文件不得被这次探测删掉");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 判据缝（有界）：一直报 delete-pending PermissionDenied 时必须在固定上限内返回。
    #[test]
    fn a_delete_pending_permission_denied_retry_is_bounded() {
        let dir = scratch("delete-pending-bounded-sim");
        let path = dir.join("race.yeban.lock");

        FORCE_LOCK_FILE_DELETE_PENDING.with(|flag| flag.set(true));
        FORCE_LOCK_FILE_PERMISSION_DENIED_ALWAYS.with(|flag| flag.set(true));
        let started = std::time::Instant::now();
        let error = open_lock_file(&path).expect_err("一直 delete-pending 时必须报错");
        let elapsed = started.elapsed();
        assert!(
            elapsed < std::time::Duration::from_secs(2),
            "有界重试不得把保存线程拖住，实得 {elapsed:?}"
        );
        match error {
            LockError::Io(error) => assert_eq!(
                error.kind(),
                std::io::ErrorKind::PermissionDenied,
                "重试上限后应保留原始 PermissionDenied"
            ),
            other => panic!("期望 LockError::Io(PermissionDenied)，实得 {other:?}"),
        }

        FORCE_LOCK_FILE_PERMISSION_DENIED_ALWAYS.with(|flag| flag.set(false));
        FORCE_LOCK_FILE_DELETE_PENDING.with(|flag| flag.set(false));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 临时目录（每个判据独立，绝不污染仓库）。
    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "yeban-lock-identity-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).expect("临时目录");
        dir
    }

    /// ⭐ T-FIX-470 的**确定性**交错判据：A 打开旧 inode 之后、加锁之前，持有者 B
    /// 正常释放（`Drop` 会 `unlink`）。修复前 A 会锁住**孤儿 inode** 并返回成功，
    /// 随后 C `create_new` 建新 inode 也能拿到锁 ⇒ 两个持有者同时成立。
    /// 修复后 A 的身份校验发现路径已不是它锁的那个文件 ⇒ 放手重试；C 必须被拒。
    #[test]
    fn an_unlink_between_open_and_lock_cannot_produce_two_holders() {
        let dir = scratch("split");
        let project = dir.join("demo.yeban");
        let lock = lock_path(&project);

        // B：正常持有一把排他锁（文件在盘上）。
        let holder = acquire(&project, LockMode::ExclusiveWrite).expect("第一持有者");
        assert!(lock.is_file(), "持锁期间锁文件必须在");

        // A 打开之后、加锁之前，让 B 正常释放（Drop = 校验身份 + unlink + 解锁）。
        BETWEEN_OPEN_AND_LOCK
            .with(|slot| *slot.borrow_mut() = Some(Box::new(move || drop(holder))));

        let a = acquire(&project, LockMode::ExclusiveWrite)
            .expect("身份不符必须放手重试，而不是锁住已 unlink 的孤儿");
        // A 必须持有**路径此刻指向**的那个文件：第三个写者必须被拒。
        let third = acquire(&project, LockMode::ExclusiveWrite);
        assert!(
            matches!(third, Err(LockError::WouldBlock { .. })),
            "两个持有者同时成立 ⇒ inode 分裂，实得 {third:?}"
        );

        drop(a);
        assert!(!lock.exists(), "正常关闭仍应删掉锁文件（无残留）");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// ⭐ T-FIX-470 的**并发**判据：多线程交替 acquire/Drop，任一时刻成功持有者 ≤ 1。
    /// 所有写者都在真正的临界区里自增/自减共享计数器 —— 只要出现两个同时成功，
    /// `peak` 就会大于 1。
    #[test]
    fn concurrent_writers_never_hold_the_lock_at_the_same_time() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let dir = scratch("concurrent");
        let project = Arc::new(dir.join("demo.yeban"));
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));

        let mut threads = Vec::new();
        for _ in 0..4 {
            let project = Arc::clone(&project);
            let active = Arc::clone(&active);
            let peak = Arc::clone(&peak);
            threads.push(std::thread::spawn(move || {
                for _ in 0..64 {
                    if let Ok(guard) = acquire(&project, LockMode::ExclusiveWrite) {
                        let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                        peak.fetch_max(now, Ordering::SeqCst);
                        std::thread::yield_now();
                        active.fetch_sub(1, Ordering::SeqCst);
                        drop(guard);
                    }
                }
            }));
        }
        for thread in threads {
            thread.join().expect("线程不得 panic");
        }
        assert_eq!(
            peak.load(Ordering::SeqCst),
            1,
            "任一时刻成功持有者必须 ≤ 1（>1 ⇒ inode 分裂，互斥失效）"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
