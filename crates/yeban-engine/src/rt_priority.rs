//! OS 高优先级实时线程调度（[ROAD-M2-001]，T-FIX-93 第 1 项，2026-11-24）。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, Ordering};

use thiserror::Error;

/// cpal `realtime` feature 是否开启（编译期事实；供 app 侧录音前风险提示取信号）。
/// 开启后 cpal 在 WASAPI/AAudio/PipeWire/JACK 回调首帧做 MMCSS/实时提权，录音采集
/// 线程因此获得实时优先级；关闭时 Windows 录音回调以普通优先级运行。
pub const CPAL_REALTIME_ENABLED: bool = cfg!(feature = "cpal-realtime");

/// Windows MMCSS 任务名 "Pro Audio"（UTF-16 + NUL；与 cpal 的 audio_thread_priority 同款）。
/// 只在 Windows + `device` 下使用（`windows` crate 是 `device` 的 `cfg(windows)` 可选依赖）。
#[cfg(all(target_os = "windows", feature = "device"))]
const MMCSS_TASK_NAME: &[u16] = &[
    'P' as u16, 'r' as u16, 'o' as u16, ' ' as u16, 'A' as u16, 'u' as u16, 'd' as u16, 'i' as u16,
    'o' as u16, 0,
];

#[cfg(all(target_os = "windows", feature = "device"))]
use windows::Win32::System::Threading::AvSetMmThreadCharacteristicsW;
#[cfg(all(target_os = "windows", feature = "device"))]
use windows::core::PCWSTR;

/// Linux 实时调度策略（macOS 腿忽略此字段）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RtScheduler {
    /// `SCHED_FIFO`：先进先出实时调度。
    Fifo,
    /// `SCHED_RR`：时间片轮转实时调度。
    RoundRobin,
}

#[cfg(target_os = "linux")]
impl RtScheduler {
    fn linux_policy(self) -> i32 {
        match self {
            RtScheduler::Fifo => libc::SCHED_FIFO,
            RtScheduler::RoundRobin => libc::SCHED_RR,
        }
    }
}

/// macOS `THREAD_TIME_CONSTRAINT_POLICY` 的显式时长参数（微秒）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MacosTimeConstraint {
    /// 周期（µs）；音频回调场景 = 缓冲区时长。
    pub period_us: u32,
    /// 每周期保证的计算时间（µs）；不得超过 [`Self::constraint_us`]。
    pub computation_us: u32,
    /// 每周期的完成期限（µs）；不得超过 [`Self::period_us`]。
    pub constraint_us: u32,
    /// 是否可被其它线程抢占（音频回调惯例 `false`）。
    pub preemptible: bool,
}

/// 实时优先级规格。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RtPrioritySpec {
    /// Linux 实时调度策略（macOS 腿忽略）。
    pub scheduler: RtScheduler,
    /// 实时优先级；Linux 合法范围 1..=99（以 sched_get_priority_min/max 实测为准）。
    pub priority: i32,
    /// macOS 腿的显式时长参数；未给则在 macOS 上响亮拒绝（不发明缺省值）。
    pub macos: Option<MacosTimeConstraint>,
}

/// 结构化失败（响亮语义：调用方拿到枚举就能写报告，无 panic、无静默降级）。
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum RtPriorityFailure {
    /// 优先级超出平台合法范围（在任何系统调用之前拒绝）。
    #[error("invalid realtime priority {priority} (valid {valid_min}..={valid_max})")]
    InvalidPriority {
        /// 被拒的优先级值。
        priority: i32,
        /// 平台实测合法下界。
        valid_min: i32,
        /// 平台实测合法上界。
        valid_max: i32,
    },
    /// macOS 腿没有显式 time-constraint 参数（本模块不发明缺省时长）。
    #[error(
        "macOS leg requires explicit MacosTimeConstraint durations; refusing to invent defaults"
    )]
    MacosTimeConstraintRequired,
    /// macOS 时长关系违例（`computation ≤ constraint ≤ period` 且 `period > 0`）。
    #[error("invalid macOS time-constraint durations: {detail}")]
    MacosInvalidDurations {
        /// 违例说明（指明哪条关系被破坏）。
        detail: &'static str,
    },
    /// 内核拒绝（权限类：Linux 需要 `CAP_SYS_NICE` 或 `RLIMIT_RTPRIO > 0`；
    #[error("realtime priority denied (os_error={os_error}): {hint}")]
    PermissionDenied {
        /// 原始 errno（Linux 典型 `EPERM`/`EACCES`）。
        os_error: i32,
        /// 给运维/报告的响亮指引（点名权限来源与解锁路径）。
        hint: &'static str,
    },
    /// 其它内核错误（`stage` 指明是哪个调用）。
    #[error("realtime priority syscall failed at {stage} (os_error={os_error})")]
    OsError {
        /// 原始 errno（macOS 腿为 kern_return_t）。
        os_error: i32,
        /// 发生错误的调用名。
        stage: &'static str,
    },
    /// 平台没有本模块路径（Windows / 其它；见平台覆盖矩阵）。
    #[error(
        "realtime priority not implemented on {platform}; cpal's realtime feature covers WASAPI/AAudio/PipeWire/JACK there"
    )]
    UnsupportedPlatform {
        /// 平台标识（std::env::consts::OS）。
        platform: &'static str,
    },
}

/// 把 macOS 显式时长编译成 `thread_time_constraint_policy` 的 4 个 `integer_t`
pub fn validate_time_constraint(tc: &MacosTimeConstraint) -> Result<[i32; 4], RtPriorityFailure> {
    if tc.period_us == 0 {
        return Err(RtPriorityFailure::MacosInvalidDurations {
            detail: "period_us must be > 0",
        });
    }
    if tc.computation_us > tc.constraint_us {
        return Err(RtPriorityFailure::MacosInvalidDurations {
            detail: "computation_us must be <= constraint_us",
        });
    }
    if tc.constraint_us > tc.period_us {
        return Err(RtPriorityFailure::MacosInvalidDurations {
            detail: "constraint_us must be <= period_us",
        });
    }
    Ok([
        tc.period_us as i32,
        tc.computation_us as i32,
        tc.constraint_us as i32,
        if tc.preemptible { 1 } else { 0 },
    ])
}

/// 把**当前线程**设为实时优先级（失败结构化返回，绝不 panic、绝不静默）。
pub fn set_current_thread_realtime(spec: &RtPrioritySpec) -> Result<(), RtPriorityFailure> {
    #[cfg(target_os = "linux")]
    {
        let policy = spec.scheduler.linux_policy();
        let (valid_min, valid_max) = unsafe {
            // SAFETY: sched_get_priority_min/max 是无状态的纯查询 syscall，
            // 参数为编译期常量（policy 来自枚举映射，只会是 SCHED_FIFO/SCHED_RR），
            // 不解引用任何指针，不可能违反内存安全。
            (
                libc::sched_get_priority_min(policy),
                libc::sched_get_priority_max(policy),
            )
        };
        if valid_min < 0 || valid_max < 0 {
            return Err(RtPriorityFailure::OsError {
                os_error: valid_min.min(valid_max),
                stage: "sched_get_priority_min/max",
            });
        }
        if spec.priority < valid_min || spec.priority > valid_max {
            return Err(RtPriorityFailure::InvalidPriority {
                priority: spec.priority,
                valid_min,
                valid_max,
            });
        }
        let param = libc::sched_param {
            sched_priority: spec.priority,
        };
        let rc = unsafe {
            // SAFETY: sched_setscheduler 只读 &param（sched_param 按平台 ABI 初始化，
            // sched_priority 已过范围校验），pid=0 指当前线程（进程）；失败走结构化错误分支。
            libc::sched_setscheduler(0, policy, &param)
        };
        if rc != 0 {
            let err = std::io::Error::last_os_error();
            let raw = err.raw_os_error().unwrap_or(0);
            return Err(match raw {
                libc::EPERM | libc::EACCES => RtPriorityFailure::PermissionDenied {
                    os_error: raw,
                    hint: "needs CAP_SYS_NICE or RLIMIT_RTPRIO > 0 (container/sandbox \
                           defaults deny it); grant via setcap/limits/rtkit or run privileged",
                },
                _ => RtPriorityFailure::OsError {
                    os_error: raw,
                    stage: "sched_setscheduler",
                },
            });
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        let tc = spec
            .macos
            .ok_or(RtPriorityFailure::MacosTimeConstraintRequired)?;
        let fields = validate_time_constraint(&tc)?;
        const THREAD_TIME_CONSTRAINT_POLICY: u32 = 2;
        // SAFETY: Mach 公开 ABI（审计注记见模块文档）：integer_t = i32，端口 = u32。
        unsafe extern "C" {
            fn mach_thread_self() -> u32;
            fn thread_policy_set(thread: u32, flavor: u32, policy: *mut i32, count: u32) -> i32;
        }
        let mut policy = fields;
        let port = unsafe {
            // SAFETY: mach_thread_self 无参数，返回当前线程的 send right（端口），
            // 任何返回值都是合法端口名（MACH_PORT_NULL 亦会被 thread_policy_set 拒绝并走错误分支）。
            mach_thread_self()
        };
        let kr = unsafe {
            // SAFETY: thread_policy_set 按公开 ABI 调用：policy 指向栈上 [i32; 4]
            // （正好 4 个 integer_t，与 THREAD_TIME_CONSTRAINT_POLICY 的 count=4 匹配），
            // 内容已过 validate_time_constraint 校验；仅写策略不接管内存。
            thread_policy_set(
                port,
                THREAD_TIME_CONSTRAINT_POLICY,
                policy.as_mut_ptr(),
                policy.len() as u32,
            )
        };
        if kr != 0 {
            return Err(RtPriorityFailure::OsError {
                os_error: kr,
                stage: "thread_policy_set(THREAD_TIME_CONSTRAINT_POLICY)",
            });
        }
        Ok(())
    }

    #[cfg(all(target_os = "windows", feature = "device"))]
    {
        // Windows 腿（T-FIX-2015994）：MMCSS "Pro Audio"。AvSetMmThreadCharacteristicsW
        // 只对调用线程生效；探针的 attempt_once 保证每条回调线程只尝试一次。
        // spec 在此腿未用（MMCSS 只认固定任务名，不读调度参数），显式丢弃以免
        // Windows 侧 clippy -D warnings 报 unused variable（Linux/macOS 腿用 spec，
        // 故该告警只在 Windows 出现）。
        let _ = spec;
        // 返回的 Avrt 句柄故意不保存：AvRevertMmThreadCharacteristics 必须在同一线程
        // 调用，探针没有线程退出钩子；线程退出时 Windows 自动释放 MMCSS 特性。
        // （该句柄不是内核句柄，⛔ 不得 CloseHandle，只能 AvRevert。）
        let mut task_index: u32 = 0;
        let result = unsafe {
            // SAFETY: AvSetMmThreadCharacteristicsW 按公开 ABI 调用：taskname 指向
            // 静态 NUL 结尾 UTF-16 缓冲，taskindex 指向栈上 u32；只读入参、不接管内存。
            AvSetMmThreadCharacteristicsW(PCWSTR(MMCSS_TASK_NAME.as_ptr()), &mut task_index)
        };
        match result {
            Ok(_handle) => Ok(()),
            Err(error) => Err(RtPriorityFailure::OsError {
                os_error: error.code().0,
                stage: "AvSetMmThreadCharacteristicsW",
            }),
        }
    }

    #[cfg(all(target_os = "windows", not(feature = "device")))]
    {
        let _ = spec;
        Err(RtPriorityFailure::UnsupportedPlatform {
            platform: std::env::consts::OS,
        })
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = spec;
        Err(RtPriorityFailure::UnsupportedPlatform {
            platform: std::env::consts::OS,
        })
    }
}

/// 首回调自检的**观测状态**。`Pending` 只在流已建但回调尚未跑第一帧时出现；
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RtPriorityOutcome {
    /// 回调尚未跑第一帧（或自检正在进行）。
    Pending,
    /// 当前回调线程已按 [`RtPrioritySpec`] 设置成功。
    Applied,
    /// 设置失败；[`RtPriorityReport::failure`] 给出结构化原因。
    Failed,
}

/// 一条音频回调线程的实时优先级**快照**（控制面读；不分配、不阻塞回调）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RtPriorityReport {
    /// 自检状态。
    pub outcome: RtPriorityOutcome,
    /// 请求的调度策略（macOS 腿忽略）。
    pub scheduler: RtScheduler,
    /// 请求的 Linux 优先级（macOS 腿忽略）。
    pub priority: i32,
    /// 失败原因；`Pending` / `Applied` 时为 `None`。
    pub failure: Option<RtPriorityFailure>,
}

impl RtPriorityReport {
    /// 一行控制面机器读数（`RT-PRIORITY state=... ...`）。
    #[must_use]
    pub fn machine_line(&self) -> String {
        let state = match self.outcome {
            RtPriorityOutcome::Pending => "pending",
            RtPriorityOutcome::Applied => "applied",
            RtPriorityOutcome::Failed => "failed",
        };
        let scheduler = match self.scheduler {
            RtScheduler::Fifo => "fifo",
            RtScheduler::RoundRobin => "round-robin",
        };
        let mut line = format!(
            "RT-PRIORITY state={state} scheduler={scheduler} priority={}",
            self.priority
        );
        if let Some(failure) = &self.failure {
            let detail = match failure {
                RtPriorityFailure::InvalidPriority {
                    valid_min,
                    valid_max,
                    ..
                } => format!("reason=invalid-priority valid_min={valid_min} valid_max={valid_max}"),
                RtPriorityFailure::MacosTimeConstraintRequired => {
                    "reason=macos-time-constraint-required".to_owned()
                }
                RtPriorityFailure::MacosInvalidDurations { .. } => {
                    "reason=macos-invalid-durations".to_owned()
                }
                RtPriorityFailure::PermissionDenied { os_error, .. } => {
                    format!("reason=permission-denied os_error={os_error}")
                }
                RtPriorityFailure::OsError { os_error, stage } => {
                    format!("reason=os-error os_error={os_error} stage={stage}")
                }
                RtPriorityFailure::UnsupportedPlatform { platform } => {
                    format!("reason=unsupported-platform platform={platform}")
                }
            };
            line.push(' ');
            line.push_str(&detail);
        }
        line
    }
}

const STATE_PENDING: u8 = 0;
const STATE_APPLYING: u8 = 1;
const STATE_APPLIED: u8 = 2;
const STATE_FAILED: u8 = 3;

const FAIL_INVALID_PRIORITY: u8 = 1;
const FAIL_MACOS_CONSTRAINT_REQUIRED: u8 = 2;
const FAIL_MACOS_INVALID_DURATIONS: u8 = 3;
const FAIL_PERMISSION_DENIED: u8 = 4;
const FAIL_OS_ERROR: u8 = 5;
const FAIL_UNSUPPORTED: u8 = 6;

const PERMISSION_HINT: &str = "needs CAP_SYS_NICE or RLIMIT_RTPRIO > 0 (container/sandbox \
                               defaults deny it); grant via setcap/limits/rtkit or run privileged";

/// 回调线程首帧共享的原子格：**只存标量**，回调里零分配、零锁。
#[derive(Debug)]
struct CallbackCell {
    /// 首帧自检的唯一门（`swap` 保证只尝试一次）。
    attempted: AtomicBool,
    /// [`STATE_*`]。
    state: AtomicU8,
    /// [`FAIL_*`]。
    failure_code: AtomicU8,
    /// 失败参数的三个槽（按变体解释：os_error / priority / min / max / detail）。
    arg0: AtomicI32,
    arg1: AtomicI32,
    arg2: AtomicI32,
}

impl CallbackCell {
    const fn new() -> Self {
        Self {
            attempted: AtomicBool::new(false),
            state: AtomicU8::new(STATE_PENDING),
            failure_code: AtomicU8::new(0),
            arg0: AtomicI32::new(0),
            arg1: AtomicI32::new(0),
            arg2: AtomicI32::new(0),
        }
    }

    fn record(&self, result: Result<(), RtPriorityFailure>) {
        match result {
            Ok(()) => self.state.store(STATE_APPLIED, Ordering::Release),
            Err(failure) => {
                let (code, arg0, arg1, arg2) = match failure {
                    RtPriorityFailure::InvalidPriority {
                        priority,
                        valid_min,
                        valid_max,
                    } => (FAIL_INVALID_PRIORITY, priority, valid_min, valid_max),
                    RtPriorityFailure::MacosTimeConstraintRequired => {
                        (FAIL_MACOS_CONSTRAINT_REQUIRED, 0, 0, 0)
                    }
                    RtPriorityFailure::MacosInvalidDurations { detail } => {
                        let detail_code = match detail {
                            "period_us must be > 0" => 1,
                            "computation_us must be <= constraint_us" => 2,
                            "constraint_us must be <= period_us" => 3,
                            _ => 0,
                        };
                        (FAIL_MACOS_INVALID_DURATIONS, detail_code, 0, 0)
                    }
                    RtPriorityFailure::PermissionDenied { os_error, .. } => {
                        (FAIL_PERMISSION_DENIED, os_error, 0, 0)
                    }
                    RtPriorityFailure::OsError { os_error, stage } => {
                        let stage_code = match stage {
                            "sched_get_priority_min/max" => 1,
                            "sched_setscheduler" => 2,
                            "thread_policy_set(THREAD_TIME_CONSTRAINT_POLICY)" => 3,
                            _ => 0,
                        };
                        (FAIL_OS_ERROR, os_error, stage_code, 0)
                    }
                    RtPriorityFailure::UnsupportedPlatform { .. } => (FAIL_UNSUPPORTED, 0, 0, 0),
                };
                self.failure_code.store(code, Ordering::Relaxed);
                self.arg0.store(arg0, Ordering::Relaxed);
                self.arg1.store(arg1, Ordering::Relaxed);
                self.arg2.store(arg2, Ordering::Relaxed);
                self.state.store(STATE_FAILED, Ordering::Release);
            }
        }
    }

    fn failure(&self) -> Option<RtPriorityFailure> {
        let code = self.failure_code.load(Ordering::Relaxed);
        let arg0 = self.arg0.load(Ordering::Relaxed);
        let arg1 = self.arg1.load(Ordering::Relaxed);
        let arg2 = self.arg2.load(Ordering::Relaxed);
        match code {
            FAIL_INVALID_PRIORITY => Some(RtPriorityFailure::InvalidPriority {
                priority: arg0,
                valid_min: arg1,
                valid_max: arg2,
            }),
            FAIL_MACOS_CONSTRAINT_REQUIRED => Some(RtPriorityFailure::MacosTimeConstraintRequired),
            FAIL_MACOS_INVALID_DURATIONS => Some(RtPriorityFailure::MacosInvalidDurations {
                detail: match arg0 {
                    1 => "period_us must be > 0",
                    2 => "computation_us must be <= constraint_us",
                    3 => "constraint_us must be <= period_us",
                    _ => "unknown duration violation",
                },
            }),
            FAIL_PERMISSION_DENIED => Some(RtPriorityFailure::PermissionDenied {
                os_error: arg0,
                hint: PERMISSION_HINT,
            }),
            FAIL_OS_ERROR => Some(RtPriorityFailure::OsError {
                os_error: arg0,
                stage: match arg1 {
                    1 => "sched_get_priority_min/max",
                    2 => "sched_setscheduler",
                    3 => "thread_policy_set(THREAD_TIME_CONSTRAINT_POLICY)",
                    _ => "unknown",
                },
            }),
            FAIL_UNSUPPORTED => Some(RtPriorityFailure::UnsupportedPlatform {
                platform: std::env::consts::OS,
            }),
            _ => None,
        }
    }
}

/// 音频回调线程的实时优先级**探针**。
#[derive(Clone, Debug)]
pub struct RtPriorityProbe {
    cell: Arc<CallbackCell>,
    spec: RtPrioritySpec,
}

impl RtPriorityProbe {
    /// 建探针；此时回调还没跑，状态为 `Pending`（无实时腿的平台为结构化 `Failed`；
    /// Windows 自 T-FIX-2015994 起走 MMCSS 腿，不再构造即失败）。
    #[must_use]
    pub fn new(spec: RtPrioritySpec) -> Self {
        let cell = Arc::new(CallbackCell::new());
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            cell.failure_code.store(FAIL_UNSUPPORTED, Ordering::Relaxed);
            cell.state.store(STATE_FAILED, Ordering::Release);
        }
        Self { cell, spec }
    }

    /// 回调首帧调用；`swap` 保证全生命周期只尝试一次。后续帧只读一个原子量。
    pub fn attempt_once(&self) {
        if self.cell.attempted.load(Ordering::Acquire)
            || self
                .cell
                .attempted
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            return;
        }
        self.cell.state.store(STATE_APPLYING, Ordering::Release);
        self.cell.record(set_current_thread_realtime(&self.spec));
    }

    /// 读当前快照（控制面；不阻塞回调）。
    #[must_use]
    pub fn report(&self) -> RtPriorityReport {
        let state = self.cell.state.load(Ordering::Acquire);
        let outcome = match state {
            STATE_APPLIED => RtPriorityOutcome::Applied,
            STATE_FAILED => RtPriorityOutcome::Failed,
            _ => RtPriorityOutcome::Pending,
        };
        let failure = if state == STATE_FAILED {
            self.cell.failure()
        } else {
            None
        };
        RtPriorityReport {
            outcome,
            scheduler: self.spec.scheduler,
            priority: self.spec.priority,
            failure,
        }
    }
}
