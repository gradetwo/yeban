//! 调试输出汇点（T-FIX-70）：进程内调试诊断的开关与落点。
//!
//! ## 双通道口径（T-FIX-2019657 登记）
//!
//! 进程内有两条刻意分开的控制台通道，不要混为一谈：
//!
//! - **调试诊断通道（本模块）**：只管调试诊断行。受 `enabled` 开关门控
//!   （`--debug` / 设置 → 调试输出），开启时逐行打控制台、进
//!   `recent_lines` 环形缓冲与 `--log-file` 副本，供诊断包采集；关闭时
//!   整批丢弃。面向开发排障，默认静默是对的。
//! - **响亮拒绝/失败通知通道（独立刻意通道）**：`yeban-app` 生产代码里
//!   二百余处直写 `eprintln!` 的拒绝、失败与降级通知**不经本模块**——
//!   不受调试开关控制、也不进环形缓冲/诊断包。它们默认不能静默：用户
//!   操作被拒、文件打不开、回退发生时必须当场响亮，直写 stderr 是其
//!   日志面。本模块不是、也不打算成为它们的汇点；不要为「统一」把它们
//!   迁进本模块（关掉调试开关绝不能连拒绝通知一起关掉）。
//!
//! ## 新增代码二选一判据
//!
//! - 只是给开发看的排障信息（状态转储、时序、内部计数）→ 走本模块
//!   [`emit`]，接受开关门控。
//! - 面向用户的拒绝/失败/降级 → 走响亮通道，且**优先已有的 UI/toast
//!   面**让用户当场看见；stderr 直写只作日志面补充，不得只有 stderr
//!   而界面无声，也不得借本模块的开关把拒绝变静默。

use std::collections::VecDeque;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

/// 进程内保留的近期调试日志行上限（供诊断包采集 `logs/session-debug.log`）。
const RECENT_LOG_RING_CAPACITY: usize = 500;
/// 诊断包读取 `--log-file` 副本的尾部上限（256 KiB）。
const LOG_FILE_TAIL_CAP: usize = 256 * 1024;

/// 汇点状态（进程内单份）。
struct DebugState {
    /// 当前是否放行调试行。
    enabled: bool,
    /// `--log-file` 的文件副本（`init` 时打开；写失败后置 `None` 停写）。
    log_file: Option<File>,
    /// `--log-file` 的路径（供诊断包采集回读）。
    log_file_path: Option<PathBuf>,
    /// 近期发出的调试行环形缓冲（供诊断包采集）。
    recent_lines: VecDeque<String>,
}

static STATE: OnceLock<Mutex<DebugState>> = OnceLock::new();

fn state() -> &'static Mutex<DebugState> {
    STATE.get_or_init(|| {
        Mutex::new(DebugState {
            enabled: false,
            log_file: None,
            log_file_path: None,
            recent_lines: VecDeque::with_capacity(RECENT_LOG_RING_CAPACITY),
        })
    })
}

/// 毒化恢复告警只记一次（之后每次 emit 都喊会淹没日志）。
static POISON_WARNED: AtomicBool = AtomicBool::new(false);

/// 取汇点状态锁：持锁线程 panic 毒化后恢复守卫继续（`into_inner`），
/// 不让日志汇点把一次故障放大成之后每次 emit 都 panic；恢复时响亮记一次告警。
fn lock_state() -> MutexGuard<'static, DebugState> {
    match state().lock() {
        Ok(guard) => guard,
        Err(poisoned) => {
            if !POISON_WARNED.swap(true, Ordering::Relaxed) {
                eprintln!(
                    "[yeban-app] 调试汇点状态锁已被毒化（持锁线程 panic 过）—— 已恢复守卫继续，调试输出不中断"
                );
            }
            poisoned.into_inner()
        }
    }
}

fn push_recent(guard: &mut DebugState, lines: &[String]) {
    for line in lines {
        if guard.recent_lines.len() >= RECENT_LOG_RING_CAPACITY {
            guard.recent_lines.pop_front();
        }
        guard.recent_lines.push_back(line.clone());
    }
}

/// 启动时定案（`main` 在参数解析后、路径分流前调用一次）：写入开关与
pub fn init(enabled: bool, log_file: Option<&Path>) -> Result<(), String> {
    let mut guard = lock_state();
    if let Some(path) = log_file {
        let file = File::create(path).map_err(|error| {
            format!(
                "--log-file {} 打不开（{error}），调试日志无处落盘",
                path.display()
            )
        })?;
        guard.log_file = Some(file);
        guard.log_file_path = Some(path.to_path_buf());
    }
    guard.enabled = enabled;
    Ok(())
}

/// 当前是否放行调试行。
#[must_use]
pub fn enabled() -> bool {
    lock_state().enabled
}

/// 运行期翻转（主菜单「设置 → 调试输出」的落点）：即时对之后经 [`emit`]
pub fn set_enabled(enabled: bool) {
    lock_state().enabled = enabled;
}

/// 放行一批调试行：开启时逐行 `println!`（与 [`crate::cli::emit`] 同形）
pub fn emit(lines: &[String]) {
    let mut guard = lock_state();
    if !guard.enabled {
        return;
    }
    push_recent(&mut guard, lines);
    for line in lines {
        println!("{line}");
    }
    write_to_log(&mut guard, lines);
}

/// 只把一批行追加进日志文件（⛔ 不打控制台）：给「行已经由调用方自己
pub fn append_to_log(lines: &[String]) {
    let mut guard = lock_state();
    push_recent(&mut guard, lines);
    write_to_log(&mut guard, lines);
}

/// 采集本进程近期调试日志与 `--log-file` 副本（供诊断包 `logs/` 使用，T-FIX-2004543）。
#[must_use]
pub fn recent_log_entries() -> Vec<(String, Vec<u8>)> {
    let (ring_lines, log_file_path) = {
        let guard = lock_state();
        let lines: Vec<String> = guard.recent_lines.iter().cloned().collect();
        (lines, guard.log_file_path.clone())
    };
    let mut entries = Vec::new();
    if !ring_lines.is_empty() {
        let mut text = ring_lines.join("\n");
        text.push('\n');
        entries.push(("session-debug.log".to_owned(), text.into_bytes()));
    }
    if let Some(path) = log_file_path
        && let Ok(bytes) = std::fs::read(&path)
        && !bytes.is_empty()
    {
        let capped = if bytes.len() > LOG_FILE_TAIL_CAP {
            let mut out = b"[truncated: showing last bytes]\n".to_vec();
            out.extend_from_slice(&bytes[bytes.len() - LOG_FILE_TAIL_CAP..]);
            out
        } else {
            bytes
        };
        entries.push(("debug-file.log".to_owned(), capped));
    }
    entries
}

/// 日志文件副本的写入（[`emit`] 与 [`append_to_log`] 共用）：逐行追加
fn write_to_log(guard: &mut DebugState, lines: &[String]) {
    if guard.log_file.is_none() {
        return;
    }
    let mut failure: Option<std::io::Error> = None;
    {
        let file = guard.log_file.as_mut().expect("刚查过是 Some");
        for line in lines {
            if let Err(error) = writeln!(file, "{line}") {
                failure = Some(error);
                break;
            }
        }
        if failure.is_none() {
            let _ = file.flush();
        }
    }
    if let Some(error) = failure {
        eprintln!("[yeban-app] 调试日志文件写入失败（{error}）—— 已停止写文件，控制台调试输出继续");
        guard.log_file = None;
    }
}

/// 设备枚举调试行（输出 + 输入两个方向）：每台一行 —— 名称、是否默认、
#[must_use]
pub fn device_enumeration_lines() -> Vec<String> {
    let mut lines = Vec::new();
    match yeban_engine::device::enumerate_output_devices() {
        Ok(devices) => {
            lines.push(format!("[debug] 输出设备枚举: {} 台", devices.len()));
            for (index, device) in devices.iter().enumerate() {
                lines.push(format!(
                    "[debug] 输出设备[{index}]: {:?} 默认={} 默认配置={} ch @ {} Hz {:?} 支持: {} 降级: {}",
                    device.name,
                    if device.is_default { "是" } else { "否" },
                    device.channels,
                    device.sample_rate,
                    device.sample_format,
                    device.supported,
                    device.degraded.as_deref().unwrap_or("无"),
                ));
            }
        }
        Err(error) => lines.push(format!("[debug] 输出设备枚举失败: {error}")),
    }
    match yeban_engine::device::enumerate_input_devices() {
        Ok(devices) => {
            lines.push(format!("[debug] 输入设备枚举: {} 台", devices.len()));
            for (index, device) in devices.iter().enumerate() {
                lines.push(format!(
                    "[debug] 输入设备[{index}]: {:?} 默认={} 默认配置={} ch @ {} Hz {:?} 支持: {} 降级: {}",
                    device.name,
                    if device.is_default { "是" } else { "否" },
                    device.channels,
                    device.sample_rate,
                    device.sample_format,
                    device.supported,
                    device.degraded.as_deref().unwrap_or("无"),
                ));
            }
        }
        Err(error) => lines.push(format!("[debug] 输入设备枚举失败: {error}")),
    }
    lines
}

/// 打开失败时的协商 trace 调试行：对默认输出设备做一次只协商、不建流的
#[must_use]
pub fn output_negotiation_trace_lines(want: &yeban_engine::device::EngineConfig) -> Vec<String> {
    yeban_engine::device::trace_output_negotiation(want)
        .into_iter()
        .map(|line| format!("[debug] {line}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_rejects_an_unwritable_log_file_loudly() {
        let path = Path::new("/nonexistent-dir-yeban-test/debug.log");
        let error = init(false, Some(path)).expect_err("打不开的日志文件必须响亮失败");
        assert!(error.contains("debug.log"), "错误原文须点名路径: {error}");
    }

    #[test]
    fn emit_survives_a_poisoned_state_lock() {
        let poisoner = std::thread::spawn(|| {
            let _guard = state().lock().expect("毒化前状态锁应可取");
            panic!("故意毒化调试汇点状态锁");
        });
        assert!(poisoner.join().is_err(), "毒化线程须 panic");
        assert!(state().is_poisoned(), "状态锁须已毒化");
        // 毒化后汇点各入口不得再 panic（恢复守卫继续）。
        emit(&["[debug] 毒化后仍可 emit".to_owned()]);
        let _ = enabled();
        set_enabled(false);
        append_to_log(&["[debug] 毒化后仍可追加".to_owned()]);
        let _ = recent_log_entries();
    }
}
