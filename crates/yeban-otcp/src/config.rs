//! 驱动配置：二进制路径、任务根、显示、超时、自测记录。

use std::path::PathBuf;

#[cfg(feature = "test-support")]
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

/// 测试用的默认控制根覆盖；只在 `test-support` feature 下打进构建。
#[cfg(feature = "test-support")]
static DEFAULT_CONTROL_ROOT_OVERRIDE: OnceLock<PathBuf> = OnceLock::new();

/// 仅供测试把 [`OtcpConfig::default`] 的控制根指到进程私有目录。
#[cfg(feature = "test-support")]
#[doc(hidden)]
#[must_use]
pub fn set_default_control_root_override_for_tests(root: PathBuf) -> bool {
    DEFAULT_CONTROL_ROOT_OVERRIDE.set(root).is_ok()
}

/// 默认控制根：生产恒为历史 `$TMPDIR/yeban-otcp`；测试 feature 下可被进程内覆盖。
fn default_control_root() -> PathBuf {
    #[cfg(feature = "test-support")]
    {
        if let Some(root) = DEFAULT_CONTROL_ROOT_OVERRIDE.get() {
            return root.clone();
        }
    }
    std::env::temp_dir().join("yeban-otcp")
}

/// 超时（毫秒／秒，见设计稿 §2）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OtcpTimeouts {
    /// `session.hello` 必须在连接后 2000 ms 内发出（spec 固定值）。
    pub hello_ms: u64,
    /// `ready.json` 等待上限（秒）。
    pub ready_secs: u64,
    /// F0 等待预算（秒）。
    pub f0_wait_secs: u64,
    /// 导出等待预算（秒）。
    pub export_wait_secs: u64,
    /// 单次 `job.get` 长轮询上限（毫秒，spec 上限 30000）。
    pub job_poll_ms: u64,
    /// 整任务预算（秒）。
    pub job_budget_secs: u64,
    /// `app.quit` 后等进程退出的上限（秒）。
    pub quit_wait_secs: u64,
    /// SIGTERM 后等进程退出的上限（秒）。
    pub term_wait_secs: u64,
}

impl Default for OtcpTimeouts {
    fn default() -> Self {
        Self {
            hello_ms: 2000,
            ready_secs: 30,
            f0_wait_secs: 180,
            export_wait_secs: 120,
            job_poll_ms: 30_000,
            job_budget_secs: 600,
            quit_wait_secs: 10,
            term_wait_secs: 5,
        }
    }
}

/// 显示配置（设计稿 §1.4：模态框恢复需要编辑器窗口）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DisplayConfig {
    /// 继承进程的 `DISPLAY`（未设时由 supervisor 决定是否包 `xvfb-run`）。
    #[default]
    Inherit,
    /// 显式 X 显示（如 `:1`）。
    Explicit(String),
    /// 用 `xvfb-run` 包起来跑（须实测 Xvfb 下 `ui.getState` 可用）。
    Xvfb,
}

/// OTCP 并发校正任务上限的单一事实源（审计 348 B-02）。
///
/// 手册（user-guide ch03）记载的并发上限为 4；[`OtcpConfig`] 缺省值与
/// MCP/GUI 共用提交路径的槽位闸门都必须从这里取值，禁止再各自写死一份
/// 数字形成静默双轨。
pub const DEFAULT_MAX_CONCURRENT_JOBS: usize = 4;

/// 驱动配置。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OtcpConfig {
    /// OpenTune Standalone 二进制（API 分支构建，含 control API）。
    pub opentune_bin: PathBuf,
    /// 任务根目录（每任务一个子目录，模式 0700）。
    pub control_root: PathBuf,
    /// 显示配置。
    pub display: DisplayConfig,
    /// 最大并行校正任务数（缺省 [`DEFAULT_MAX_CONCURRENT_JOBS`]，与手册一致；
    /// 提交路径的槽位闸门读此字段，不另设常量）。
    pub max_concurrent_jobs: usize,
    /// 超时表。
    pub timeouts: OtcpTimeouts,
    /// A4 频率（Hz，缺省 440）。
    pub tuning_hz: f32,
    /// 量测门：导出文件相对音符目标的中位 |偏差| 上限（音分，缺省 50）。
    pub measure_gate_cents: f32,
    /// 可选的 OpenTune 二进制 SHA-256 指纹固定（64 位十六进制；缺省读 `YEBAN_OPENTUNE_BIN_SHA256`）。
    #[serde(default)]
    pub opentune_bin_sha256: Option<String>,
}

impl Default for OtcpConfig {
    fn default() -> Self {
        Self {
            opentune_bin: default_bin_path(),
            control_root: default_control_root(),
            display: DisplayConfig::default(),
            max_concurrent_jobs: DEFAULT_MAX_CONCURRENT_JOBS,
            timeouts: OtcpTimeouts::default(),
            tuning_hz: 440.0,
            measure_gate_cents: 50.0,
            opentune_bin_sha256: default_bin_sha256(),
        }
    }
}

/// 缺省二进制 SHA-256 固定值（环境变量 `YEBAN_OPENTUNE_BIN_SHA256`）。
pub const ENV_OPENTUNE_BIN_SHA256: &str = "YEBAN_OPENTUNE_BIN_SHA256";

/// 读取可选的 OpenTune 二进制 SHA-256 固定值。
#[must_use]
pub fn default_bin_sha256() -> Option<String> {
    std::env::var(ENV_OPENTUNE_BIN_SHA256)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

/// 缺省二进制路径：`YEBAN_OPENTUNE_BIN` ＞ `~/.local/bin/OpenTune`。
#[must_use]
pub fn default_bin_path() -> PathBuf {
    if let Some(path) = std::env::var("YEBAN_OPENTUNE_BIN")
        .ok()
        .filter(|path| !path.is_empty())
    {
        return PathBuf::from(path);
    }
    home_dir().join(".local").join("bin").join("OpenTune")
}

/// 用户家目录（`HOME` 环境变量；取不到时退回当前目录）。
#[must_use]
pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

impl OtcpConfig {
    /// 自测记录文件（控制根下的 `self-test.json`）。
    #[must_use]
    pub fn self_test_path(&self) -> PathBuf {
        self.control_root.join("self-test.json")
    }

    /// 任务目录（控制根下的 `jobs/<job_id>`；收据与导出文件住这里，
    #[must_use]
    pub fn job_dir(&self, job_id: &str) -> PathBuf {
        let segment = if crate::discovery::validate_job_id(job_id).is_ok() {
            job_id
        } else {
            "_invalid_job_id"
        };
        self.control_root.join("jobs").join(segment)
    }

    /// 服务端临时目录（控制根下的 `tmp/<job_id>`；`OPENTUNE_DATA_DIR`
    #[must_use]
    pub fn job_tmp_dir(&self, job_id: &str) -> PathBuf {
        let segment = if crate::discovery::validate_job_id(job_id).is_ok() {
            job_id
        } else {
            "_invalid_job_id"
        };
        self.control_root.join("tmp").join(segment)
    }

    /// 任务收据路径（任务目录下的 `receipt.json`）。
    #[must_use]
    pub fn receipt_path(&self, job_id: &str) -> PathBuf {
        self.job_dir(job_id).join("receipt.json")
    }

    /// 片段 → 任务索引文件（控制根下的 `clip-index.json`）。
    #[must_use]
    pub fn clip_index_path(&self) -> PathBuf {
        self.control_root.join("clip-index.json")
    }
}

/// 自测记录（设计稿 §6.3）：构建是否含无声间隙修补。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelfTestRecord {
    /// 自测时所见的构建提交号（`session.info` 的 `build.commit`）。
    pub build_commit: String,
    /// 无声间隙导出：`pass` = 修补已在构建里，`fail` = 缺陷仍在，
    pub unvoiced_gap: String,
    /// 自测完成时间（UTC，ISO 8601）。
    pub at: String,
}

impl SelfTestRecord {
    /// 未跑过的记录。
    #[must_use]
    pub fn unknown() -> Self {
        Self {
            build_commit: String::new(),
            unvoiced_gap: "unknown".to_owned(),
            at: String::new(),
        }
    }

    /// 该记录是否对应当前构建（提交号相同且已跑过）。
    #[must_use]
    pub fn matches_build(&self, build_commit: &str) -> bool {
        !build_commit.is_empty()
            && self.build_commit == build_commit
            && self.unvoiced_gap != "unknown"
    }
}

/// 驱动状态（状态工具一次返回：构建提交 + 自测 + 可达性）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DriverStatus {
    /// 二进制是否存在且可执行。
    pub binary_present: bool,
    /// 二进制路径（原样回显，不展开）。
    pub binary_path: PathBuf,
    /// 自测记录（未跑过时 `unvoiced_gap` 为 `unknown`）。
    pub self_test: SelfTestRecord,
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_MAX_CONCURRENT_JOBS, OtcpConfig};

    /// Regression (audit 348 B-02): the OTCP concurrency limit must have a
    /// single source of truth. The manual documents 4 concurrent correction
    /// jobs and the MCP slot gate enforced 4, while this config default said
    /// 2 and was never read — a silent dual track. The config default is the
    /// single source and must equal the documented/enforced value.
    #[test]
    fn default_max_concurrent_jobs_matches_documented_limit() {
        assert_eq!(DEFAULT_MAX_CONCURRENT_JOBS, 4);
        assert_eq!(
            OtcpConfig::default().max_concurrent_jobs,
            DEFAULT_MAX_CONCURRENT_JOBS
        );
    }
}
